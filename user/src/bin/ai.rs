//! ai — служба Domovoy AI. Работает вне ядра, как обычная программа.
//!
//! Ядро сообщает ей о событиях через ИИ-шину и принимает от неё подсказки,
//! но никогда её не ждёт: если служба зависнет или её не будет, система
//! работает по обычным правилам. Кто именно решает — задаёт `Model`: сейчас
//! это простые встроенные правила, позже на это место встанет локальная
//! модель или Claude.
//!
//! Программы с правом на службу могут спросить, чем она занята: это основа
//! журнала прозрачности ИИ.
#![no_std]
#![no_main]

use domovoy_user::screen::setting;
use domovoy_user::*;

/// ИИ-шина ядра и канал, куда приходят вопросы программ и уведомления шины.
const BUS: u64 = 0;
const REQUESTS: u64 = 1;
/// Программа, которая говорит с моделью по сети.
const CONNECTOR: u64 = 2;
/// Файловая служба и общая с ней память: там хранится журнал.
const FILES: u64 = 3;
const JOURNAL: u64 = 4;
/// Файл с настройками системы: третий байт — разрешения службы.
const SETTINGS_FILE: &str = "settings.dat";

/// Тот, кто принимает решения. Получает событие ядра и может ответить
/// подсказкой: какой задаче и на сколько тиков таймера дать приоритет.
trait Model {
    const NAME: &'static str;
    fn advise(&mut self, kind: u64, task: u64) -> Option<(u64, u64)>;
}

/// Встроенные правила: только что запущенная программа ненадолго получает
/// приоритет, чтобы быстрее показать себя пользователю.
struct Rules;

impl Model for Rules {
    const NAME: &'static str = "built-in rules";

    fn advise(&mut self, kind: u64, task: u64) -> Option<(u64, u64)> {
        (kind == event::TASK_STARTED).then_some((task, 20))
    }
}

/// Сколько текста журнала держим в памяти и на диске: последние записи.
const TEXT_BYTES: usize = 4096;

/// Журнал действий службы: что она заметила и что сделала. Последние записи
/// хранятся в том виде, в каком они уходят программам, а текстом — в файле
/// на зашифрованном диске, чтобы журнал переживал перезапуск.
struct Journal {
    entries: [u64; 32],
    names: [[u8; 16]; 32],
    written: usize,
    /// Текст журнала: строка на запись, новые в конце.
    text: [u8; TEXT_BYTES],
    length: usize,
    /// Общая память с файловой службой, если диск есть.
    disk: Option<&'static mut [u8]>,
    /// Прежний журнал уже прочитан с диска (или его нет).
    loaded: bool,
    /// Текст изменился после последней записи; запись сейчас идёт.
    dirty: bool,
    pending: bool,
    /// Разница между временем по часам (секунды с 2000 года) и временем
    /// работы системы; ноль, пока драйвер часов молчит.
    clock: u64,
}

/// Дата по числу дней с 1 января 2000 года.
fn date(mut days: u64) -> (u64, u64, u64) {
    let mut year = 2000;
    loop {
        let length = if year % 4 == 0 { 366 } else { 365 };
        if days < length {
            break;
        }
        days -= length;
        year += 1;
    }
    let mut lengths = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if year % 4 == 0 {
        lengths[1] = 29;
    }
    let mut month = 0;
    while month < 11 && days >= lengths[month] {
        days -= lengths[month];
        month += 1;
    }
    (year, month as u64 + 1, days + 1)
}

impl Journal {
    fn note(&mut self, kind: u64, task: u64, hinted: bool) {
        let uptime = time() / 100;
        let name = task_name(BUS, task).filter(|_| kind < ai::BLOCKED).unwrap_or([0; 16]);
        let slot = self.written % self.entries.len();
        self.entries[slot] = (uptime & 0x7_FFFF) << 21 | (hinted as u64) << 20 | kind << 16 | task & 0xFFFF;
        self.names[slot] = name;
        self.written += 1;
        // Та же запись строкой текста — для файла на диске.
        let mut line = Line::new();
        let _ = if self.clock != 0 {
            let now = self.clock + uptime;
            let ((year, month, day), clock) = (date(now / 86400), now % 86400);
            core::fmt::write(&mut line, format_args!("{}-{:02}-{:02} {:02}:{:02}:{:02} UTC ", year, month, day, clock / 3600, clock / 60 % 60, clock % 60))
        } else {
            core::fmt::write(&mut line, format_args!("uptime {:02}:{:02}:{:02} ", uptime / 3600, uptime / 60 % 60, uptime % 60))
        };
        let length = name.iter().position(|&byte| byte == 0).unwrap_or(name.len());
        let name = core::str::from_utf8(&name[..length]).unwrap_or("?");
        let _ = match (kind, hinted) {
            (ai::ASKED, _) => core::fmt::write(&mut line, format_args!("a question was sent to Claude")),
            (ai::BLOCKED, _) => core::fmt::write(&mut line, format_args!("a question was not sent: local-only mode")),
            (ai::PERMITTED, _) => {
                let word = |bit| if task & bit != 0 { "allowed" } else { "off" };
                core::fmt::write(&mut line, format_args!("permissions changed: network {}, hints {}", word(setting::AI_NETWORK), word(setting::AI_HINTS)))
            }
            (_, true) => core::fmt::write(&mut line, format_args!("{} started, got a priority hint", name)),
            (event::ACCESS_DENIED, _) => core::fmt::write(&mut line, format_args!("{} was denied a request", name)),
            (event::TASK_KILLED, _) => core::fmt::write(&mut line, format_args!("{} was stopped by the system", name)),
            _ => core::fmt::write(&mut line, format_args!("{} did something notable", name)),
        };
        self.append(line.as_str().as_bytes());
        self.append(b"\n");
        self.dirty = true;
        self.save();
    }

    /// Дописать текст в конец; если места нет, самые старые строки уходят.
    fn append(&mut self, bytes: &[u8]) {
        let bytes = &bytes[bytes.len().saturating_sub(TEXT_BYTES)..];
        if self.length + bytes.len() > TEXT_BYTES {
            let needed = self.length + bytes.len() - TEXT_BYTES;
            let cut = self.text[needed..self.length].iter().position(|&byte| byte == b'\n').map_or(self.length, |at| needed + at + 1);
            self.text.copy_within(cut..self.length, 0);
            self.length -= cut;
        }
        self.text[self.length..self.length + bytes.len()].copy_from_slice(bytes);
        self.length += bytes.len();
    }

    /// Положить имя файла журнала в общую память с файловой службой.
    fn name_file(disk: &mut [u8]) {
        disk[..files::DATA].fill(0);
        disk[..ai::JOURNAL_FILE.len()].copy_from_slice(ai::JOURNAL_FILE.as_bytes());
    }

    /// Попросить файловую службу прочитать прежний журнал. Ответа не ждём:
    /// он придёт в канал службы, как и всё остальное.
    fn load(&mut self) {
        let asked = match self.disk.as_mut() {
            Some(disk) => {
                Self::name_file(disk);
                post(FILES, files::READ << 56)
            }
            None => false,
        };
        self.pending = asked;
        self.loaded = !asked;
    }

    /// Записать журнал на диск, если есть что и предыдущая запись закончилась.
    fn save(&mut self) {
        if !self.dirty || self.pending || !self.loaded {
            return;
        }
        let Some(disk) = self.disk.as_mut() else { return };
        Self::name_file(disk);
        disk[files::DATA..files::DATA + self.length].copy_from_slice(&self.text[..self.length]);
        self.pending = post(FILES, files::WRITE << 56 | self.length as u64);
        self.dirty = false;
    }

    /// Файловая служба ответила на чтение или запись.
    fn on_files(&mut self, reply: u64) {
        self.pending = false;
        if !self.loaded {
            self.loaded = true;
            // Прежние записи встают перед теми, что появились с запуска.
            let length = if reply == files::FAILED { 0 } else { (reply as usize).min(TEXT_BYTES) };
            let mut fresh = [0u8; TEXT_BYTES];
            let fresh_length = self.length;
            fresh[..fresh_length].copy_from_slice(&self.text[..fresh_length]);
            self.length = 0;
            if let Some(disk) = self.disk.as_ref() {
                let old = &disk[files::DATA..files::DATA + length];
                self.text[..length].copy_from_slice(old);
                self.length = length;
            }
            self.append(&fresh[..fresh_length]);
            let lines = self.text[..length].iter().filter(|&&byte| byte == b'\n').count();
            say!("journal: {} earlier records read from disk", lines);
        }
        self.save();
    }

    /// Последние записи, от старых к новым, с именами программ.
    fn recent(&self, count: usize) -> impl Iterator<Item = (u64, [u8; 16])> + '_ {
        let count = count.min(self.written).min(self.entries.len());
        (self.written - count..self.written).map(|index| (self.entries[index % self.entries.len()], self.names[index % self.entries.len()]))
    }
}

static mut JOURNAL_STORE: Journal = Journal {
    entries: [0; 32],
    names: [[0; 16]; 32],
    written: 0,
    text: [0; TEXT_BYTES],
    length: 0,
    disk: None,
    loaded: false,
    dirty: false,
    pending: false,
    clock: 0,
};

fn serve(mut model: impl Model) -> u64 {
    let (mut events, mut hints, mut alerts) = (0u64, 0u64, 0u64);
    let disk = memory_map(JOURNAL).map(|start| unsafe { core::slice::from_raw_parts_mut(start, files::JOURNAL_BYTES) });
    let journal = unsafe { &mut *(&raw mut JOURNAL_STORE) };
    journal.disk = disk;
    // Что службе разрешено. Настройки лежат на диске: читаем их первыми,
    // чтобы перезапущенная служба не забыла запретов; журнал — следом.
    let mut allowed = setting::AI_ALL;
    let mut awaiting_settings = match journal.disk.as_mut() {
        Some(disk) => {
            disk[..files::DATA].fill(0);
            disk[..SETTINGS_FILE.len()].copy_from_slice(SETTINGS_FILE.as_bytes());
            post(FILES, files::READ << 56)
        }
        None => false,
    };
    if !awaiting_settings {
        journal.load();
    }
    loop {
        let Some(message) = receive_message(REQUESTS) else { return 1 };
        if message.word >= note::BASE {
            // В шине появились события: разбираем все, что накопились.
            while let Some((kind, task)) = poll_event(BUS) {
                events += 1;
                let alert = kind == event::ACCESS_DENIED || kind == event::TASK_KILLED;
                alerts += alert as u64;
                // Если пользователь запретил подсказки, ядро их не примет:
                // служба за этим не следит, запрет держит само ядро.
                let hinted = model.advise(kind, task).is_some_and(|(target, ticks)| hint_boost(BUS, target, ticks));
                hints += hinted as u64;
                // В журнал идёт всё, что служба сделала или сочла тревожным.
                if alert || hinted {
                    journal.note(kind, task, hinted);
                }
            }
            continue;
        }
        match message.badge {
            // Ответ файловой службы на чтение или запись журнала.
            ai::BADGE_FILES if awaiting_settings => {
                awaiting_settings = false;
                if let Some(disk) = journal.disk.as_ref().filter(|_| message.word == 3) {
                    allowed = disk[files::DATA + 2] as u64 & setting::AI_ALL;
                }
                journal.load();
                continue;
            }
            ai::BADGE_FILES => {
                journal.on_files(message.word);
                continue;
            }
            // Оболочка сообщила, что пользователь изменил разрешения.
            ai::BADGE_SHELL if message.word & ai::PERMISSIONS != 0 => {
                let wanted = message.word & setting::AI_ALL;
                if wanted != allowed {
                    allowed = wanted;
                    journal.note(ai::PERMITTED, allowed, false);
                }
                continue;
            }
            // Драйвер часов сообщил время: секунды с 2000 года.
            ai::BADGE_CLOCK => {
                journal.clock = message.word.saturating_sub(time() / 100);
                continue;
            }
            _ => {}
        }
        if message.word == ai::STALL {
            // Проверка сторожа: ведём себя как зависшая модель — ждём
            // сообщения, которое никто не отправит.
            say!("asked to stall, going silent");
            if let Some(nowhere) = endpoint_create() {
                receive(nowhere);
            }
            return 1;
        }
        // Вопрос программы: отвечаем в канал, право на который она прислала.
        let Some(reply) = message.right else { continue };
        if message.word == ai::ASK {
            // Вопрос модели: разговор по сети долгий, поэтому его ведёт
            // отдельная программа, а служба только передаёт память с
            // вопросом и записывает это в журнал.
            if allowed & setting::AI_NETWORK == 0 {
                // Режим «только локально»: вопрос никуда не уходит, а
                // программа получает объяснение в той же памяти.
                journal.note(ai::BLOCKED, 0, false);
                if let Some(start) = memory_map(reply).filter(|_| memory_size(reply).is_some_and(|pages| pages >= ai::mail::PAGES)) {
                    let mail = unsafe { core::slice::from_raw_parts_mut(start, ai::mail::BYTES) };
                    ai::mail::put(mail, ai::mail::FAILED, model::LOCAL_TEXT.as_bytes());
                    memory_unmap(reply);
                }
                drop_right(reply);
                continue;
            }
            journal.note(ai::ASKED, 0, false);
            post_right(CONNECTOR, model::request(model::MAIL, 0, 0, 0), reply);
            drop_right(reply);
            continue;
        }
        if message.word == ai::QUERY {
            post(reply, ai::REPLY | ai::ENTRY << 48 | ai::MODE | allowed);
            for (kind, count) in [(ai::EVENTS, events), (ai::HINTS, hints), (ai::ALERTS, alerts)] {
                post(reply, ai::REPLY | kind << 48 | count & ai::COUNT);
            }
            for (entry, name) in journal.recent(ai::SHOWN) {
                post(reply, ai::REPLY | ai::ENTRY << 48 | entry);
                // Имя программы идёт следом, по пять байтов в слове.
                for (part, bytes) in name[..15].chunks(5).enumerate() {
                    let mut word = [0u8; 8];
                    word[..5].copy_from_slice(bytes);
                    if bytes[0] != 0 {
                        post(reply, ai::REPLY | ai::ENTRY << 48 | ai::NAME_PART | (part as u64) << 44 | u64::from_le_bytes(word));
                    }
                }
            }
        }
        drop_right(reply);
    }
}

#[no_mangle]
pub fn main() -> u64 {
    if !events_bind(BUS, REQUESTS) {
        say!("cannot listen to the ai bus");
        return 1;
    }
    say!("ready, model: {}, runs on this device", Rules::NAME);
    serve(Rules)
}
