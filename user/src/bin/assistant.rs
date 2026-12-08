//! assistant — панель Domovoy AI. Лежит на диске, запускается из меню
//! «Пуск» или командой оболочки `open assistant`.
//!
//! Показывает, чем занята служба ИИ: сколько событий системы она увидела,
//! сколько подсказок дала ядру и сколько заметила отказов и сбоев. Если
//! служба молчит, панель так и пишет — система при этом работает дальше.
//!
//! Здесь же можно задать вопрос модели Claude: текст набирается с
//! клавиатуры, Enter отправляет его. Вопрос идёт службе ИИ, та передаёт его
//! программе, которая говорит с моделью по сети; ответ приходит в общую
//! память. Панель в это время не ждёт и продолжает показывать состояние.
//!
//! Разговор помнится, пока панель открыта: с новым вопросом модели уходят
//! и прежние вопросы с ответами, так что можно уточнять и продолжать.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::cell::Cell;
use domovoy_user::draw::{corner, Rect, Surface};
use domovoy_user::icon::{Icon, LARGE};
use domovoy_user::screen::{event, setting, Window};
use domovoy_user::text::{HEADING, UI, UI_BOLD};
use domovoy_user::ui::{self, theme};
use domovoy_user::*;

/// Право открывать окна и право спрашивать службу ИИ, выданные оболочкой.
const WINDOWS: u64 = 0;
const AI: u64 = 1;

const WIDTH: i32 = 400;
const HEIGHT: i32 = 560;
const GOOD: u32 = 0x6CCB8B;
/// Сколько тиков таймера ждём ответа, прежде чем считать, что служба молчит.
const PATIENCE: u64 = 300;
/// Сколько ждём ответа модели и сколько строк ответа помещается в окне.
const MODEL_PATIENCE: u64 = 12000;
const ANSWER_LINES: usize = 8;
/// Сколько байтов прежнего разговора уходит модели с новым вопросом и
/// сколько из них может занять один ответ: длинные ответы помнятся началом.
const HISTORY_BYTES: usize = 10000;
const REMEMBERED_ANSWER: usize = 2000;
/// Сколько последних записей журнала помещается в окне.
const JOURNAL_ROWS: usize = 4;
const QUESTION_BYTES: usize = 480;

/// Разговор с моделью: что набрано, что спрошено и что с ответом.
struct Talk {
    typed: [u8; QUESTION_BYTES],
    length: usize,
    /// Последний отправленный вопрос: он виден над ответом.
    last: [u8; QUESTION_BYTES],
    last_length: usize,
    /// Память для вопроса и ответа, общая с программой, которая говорит с
    /// моделью, и время, когда вопрос ушёл.
    mail: Option<&'static mut [u8]>,
    asked: Option<u64>,
    /// Прежние вопросы и ответы: после каждой реплики стоит знак
    /// `ai::mail::TURN`. В таком виде они и уходят модели.
    history: Vec<u8>,
    /// С какой строки показан разговор и сколько строк в нём всего.
    scroll: Cell<usize>,
    total: Cell<usize>,
    /// Показать последний вопрос вверху окна при следующей отрисовке.
    follow: Cell<bool>,
}

impl Talk {
    fn typed(&self) -> &str {
        core::str::from_utf8(&self.typed[..self.length]).unwrap_or("")
    }

    /// Состояние и текст ответа.
    fn answer(&self) -> (u8, &str) {
        match &self.mail {
            Some(mail) => {
                let (state, text) = ai::mail::get(mail);
                (state, core::str::from_utf8(text).unwrap_or("The answer is not text."))
            }
            None => (0, ""),
        }
    }

    /// Отправить набранный вопрос службе ИИ.
    fn send(&mut self) {
        if self.length == 0 || self.asked.is_some() {
            return;
        }
        // Память заводим один раз и дальше пользуемся ею же.
        if self.mail.is_none() {
            // Право остаётся у панели до конца её работы.
            let Some(memory) = memory_create(ai::mail::PAGES) else { return };
            let Some(start) = memory_map(memory) else { return };
            self.mail = Some(unsafe { core::slice::from_raw_parts_mut(start, ai::mail::BYTES) });
            MEMORY.store(memory, core::sync::atomic::Ordering::Relaxed);
        }
        let memory = MEMORY.load(core::sync::atomic::Ordering::Relaxed);
        self.remember();
        let Some(mail) = self.mail.as_mut() else { return };
        let mut text = self.history.clone();
        text.extend_from_slice(&self.typed[..self.length]);
        ai::mail::put(mail, ai::mail::ASKED, &text);
        if let Some(shared) = derive(memory, rights::SEND | rights::RECEIVE) {
            post_right(AI, ai::ASK, shared);
            drop_right(shared);
        }
        self.asked = Some(time());
        self.follow.set(true);
        self.last = self.typed;
        self.last_length = self.length;
        self.length = 0;
        say!("question sent to the ai service, {} earlier turns with it", self.turns());
    }

    /// Сколько прежних реплик помнится.
    fn turns(&self) -> usize {
        self.history.iter().filter(|&&byte| byte == ai::mail::TURN as u8).count()
    }

    /// Перенести последний вопрос и ответ на него в память разговора.
    /// Вопросы без ответа не помнятся: модель их не видела.
    fn remember(&mut self) {
        let (state, answer) = self.answer();
        if state != ai::mail::ANSWERED || self.last_length == 0 {
            return;
        }
        let mut cut = answer.len().min(REMEMBERED_ANSWER);
        while !answer.is_char_boundary(cut) {
            cut -= 1;
        }
        let mut pair = Vec::new();
        pair.extend_from_slice(&self.last[..self.last_length]);
        pair.push(ai::mail::TURN as u8);
        pair.extend(answer[..cut].bytes().map(|byte| if byte == ai::mail::TURN as u8 { b' ' } else { byte }));
        if cut < answer.len() {
            pair.extend_from_slice("…".as_bytes());
        }
        if cut == 0 {
            pair.push(b' ');
        }
        pair.push(ai::mail::TURN as u8);
        self.history.extend_from_slice(&pair);
        self.last_length = 0;
        // Самое старое забывается первым, парами: вопрос и ответ.
        while self.history.len() > HISTORY_BYTES {
            let ends = self.history.iter().enumerate().filter(|(_, &byte)| byte == ai::mail::TURN as u8).map(|(at, _)| at).nth(1);
            match ends {
                Some(end) => drop(self.history.drain(..=end)),
                None => self.history.clear(),
            }
        }
    }
}

/// Право на память с вопросом и ответом.
static MEMORY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

struct Panel {
    /// Ответы службы: события, подсказки, тревоги.
    counts: [u64; 3],
    /// Когда служба отвечала в последний раз.
    answered: Option<u64>,
    /// Последние записи журнала службы и сколько их в последнем ответе.
    journal: [u64; ai::SHOWN],
    names: [[u8; 16]; ai::SHOWN],
    entries: usize,
    /// Что службе разрешено (биты `setting::AI_*`).
    allowed: u64,
    talk: Talk,
}

/// Написать текст с переносом по словам. Текст начинается со строки `base`
/// общего листа; на экран попадают строки листа с номера `skip`, не больше
/// `lines` штук. Возвращает, сколько строк в тексте.
fn wrapped(surface: &Surface, x: i32, y: i32, width: i32, lines: usize, skip: usize, base: usize, color: u32, text: &str) -> usize {
    let mut row = 0;
    for paragraph in text.split('\n') {
        let mut rest = paragraph.trim_end();
        while !rest.is_empty() {
            // Берём столько слов, сколько помещается в строку.
            let mut cut = 0;
            for (at, _) in rest.match_indices(' ').chain(core::iter::once((rest.len(), ""))) {
                if UI.width(&rest[..at]) > width {
                    break;
                }
                cut = at;
            }
            if cut == 0 {
                // Слово длиннее строки: режем его по знакам.
                cut = rest.char_indices().map(|(at, symbol)| at + symbol.len_utf8()).take_while(|&end| UI.width(&rest[..end]) <= width).last().unwrap_or(rest.len());
            }
            let sheet = base + row;
            if sheet >= skip && sheet < skip + lines {
                UI.draw(surface, x, y + (sheet - skip) as i32 * 20, color, &rest[..cut]);
            }
            rest = rest[cut..].trim_start();
            row += 1;
        }
    }
    row
}

impl Panel {
    fn draw(&self, surface: &Surface) {
        surface.fill(0, 0, WIDTH, HEIGHT, theme::WINDOW);
        surface.round_fill(24, 20, 44, 44, 12, corner::ALL, theme::ACCENT);
        LARGE.draw_centered(surface, 24, 20, 44, theme::INK, Icon::Ai);
        HEADING.draw(surface, 82, 14, theme::TEXT, "Domovoy AI");
        let alive = self.answered.is_some_and(|at| time() - at < PATIENCE);
        let (state, color) = match (alive, self.answered) {
            (true, _) if self.allowed & setting::AI_NETWORK == 0 => ("Active · local only · nothing leaves this device", GOOD),
            (true, _) => ("Active · local rules · Claude on request", GOOD),
            (false, None) => ("Waiting for the service to answer", theme::MUTED),
            (false, Some(_)) => ("Not responding", theme::ACCENT),
        };
        UI.draw(surface, 83, 48, color, state);
        // Счётчики: события, подсказки, тревоги.
        let cell = (WIDTH - 48 - 16) / 3;
        for (index, title) in ["Events seen", "Hints given", "Alerts"].iter().enumerate() {
            let card = Rect::new(24 + index as i32 * (cell + 8), 84, cell, 58);
            ui::card(surface, card);
            let mut number = Line::new();
            let _ = core::fmt::write(&mut number, format_args!("{}", self.counts[index]));
            let text = if self.answered.is_some() { number.as_str() } else { "-" };
            UI_BOLD.draw(surface, card.x + 12, card.y + 8, theme::TEXT, text);
            UI.draw(surface, card.x + 12, card.y + 30, theme::MUTED, title);
        }
        // Вопрос модели и её ответ.
        UI_BOLD.draw(surface, 24, 158, theme::TEXT, "Ask Claude");
        let field = Rect::new(24, 182, WIDTH - 48, 36);
        ui::card(surface, field);
        let typed = self.talk.typed();
        if typed.is_empty() {
            UI.draw(surface, field.x + 12, field.y + 9, theme::MUTED, "Type a question and press Enter");
        } else {
            // Длинный вопрос показываем с конца: видно то, что набирается.
            let mut from = 0;
            while UI.width(&typed[from..]) > field.width - 30 {
                from += typed[from..].chars().next().map_or(1, char::len_utf8);
            }
            let end = UI.draw(surface, field.x + 12, field.y + 9, theme::TEXT, &typed[from..]);
            surface.fill(end + 1, field.y + 9, 2, 18, theme::ACCENT);
        }
        let (state, text) = self.talk.answer();
        let waiting = self.talk.asked.is_some();
        let (color, text) = match (waiting, state) {
            (true, _) => (theme::MUTED, "Claude is thinking. The question went out over an encrypted connection."),
            (false, ai::mail::ANSWERED) => (theme::TEXT, text),
            (false, ai::mail::FAILED) => (theme::ACCENT, text),
            (false, ai::mail::ASKED) => (theme::ACCENT, "No answer came back in time."),
            _ if self.allowed & setting::AI_NETWORK == 0 => (theme::MUTED, "Local-only mode: questions are not sent anywhere. Turn it off in Settings to ask Claude."),
            _ => (theme::MUTED, "Questions go to Claude over the network. Everything else stays on this device."),
        };
        // Разговор целиком: прежние вопросы и ответы, затем последний
        // вопрос и то, что известно об ответе. Сначала считаем строки,
        // потом рисуем те, что попали в окно.
        let top = 230;
        let question = core::str::from_utf8(&self.talk.last[..self.talk.last_length]).unwrap_or("");
        let sheet = |lines: usize, skip: usize| {
            let mut row = 0;
            let earlier = core::str::from_utf8(&self.talk.history).unwrap_or("");
            for (index, turn) in earlier.split(ai::mail::TURN).filter(|turn| !turn.is_empty()).enumerate() {
                let color = if index % 2 == 0 { theme::MUTED } else { theme::TEXT };
                row += wrapped(surface, 24, top, WIDTH - 48 - 10, lines, skip, row, color, turn);
                row += index % 2;
            }
            let current = row;
            row += wrapped(surface, 24, top, WIDTH - 48 - 10, lines, skip, row, theme::MUTED, question);
            row += wrapped(surface, 24, top, WIDTH - 48 - 10, lines, skip, row, color, text);
            (row, current)
        };
        let (total, current) = sheet(0, 0);
        let last = total.saturating_sub(ANSWER_LINES);
        if self.talk.follow.replace(false) {
            self.talk.scroll.set(current);
        }
        self.talk.scroll.set(self.talk.scroll.get().min(last));
        let scroll = self.talk.scroll.get();
        sheet(ANSWER_LINES, scroll);
        self.talk.total.set(total);
        if total > ANSWER_LINES {
            // Полоса справа показывает, какая часть ответа на экране.
            let track = ANSWER_LINES as i32 * 20;
            let thumb = (track * ANSWER_LINES as i32 / total as i32).max(12);
            let offset = (track - thumb) * scroll as i32 / (total - ANSWER_LINES) as i32;
            surface.round_fill(WIDTH - 28, top, 4, track, 2, corner::ALL, theme::CARD);
            surface.round_fill(WIDTH - 28, top + offset, 4, thumb, 2, corner::ALL, theme::MUTED);
        }
        UI_BOLD.draw(surface, 24, 404, theme::TEXT, "Recent activity");
        let first = self.entries.saturating_sub(JOURNAL_ROWS);
        for (row, (entry, name)) in self.journal[first..self.entries].iter().zip(&self.names[first..]).enumerate() {
            let (kind, hinted, seconds) = (entry >> 16 & 0xF, entry >> 20 & 1 != 0, entry >> 21 & 0x7_FFFF);
            // Программу называем по имени; если его нет — по номеру задачи.
            let mut task = Line::new();
            let length = name.iter().position(|&byte| byte == 0).unwrap_or(name.len());
            let _ = match core::str::from_utf8(&name[..length]) {
                Ok(name) if !name.is_empty() => core::fmt::write(&mut task, format_args!("{}", name)),
                _ => core::fmt::write(&mut task, format_args!("program {}", entry & 0xFFFF)),
            };
            let task = task.as_str();
            let mut line = Line::new();
            let _ = core::fmt::write(&mut line, format_args!("{:02}:{:02}  ", seconds / 60, seconds % 60));
            let _ = match (kind, hinted) {
                (ai::ASKED, _) => core::fmt::write(&mut line, format_args!("a question was sent to Claude")),
                (ai::BLOCKED, _) => core::fmt::write(&mut line, format_args!("a question was not sent: local only")),
                (ai::PERMITTED, _) => {
                    let word = |bit| if entry & bit != 0 { "on" } else { "off" };
                    core::fmt::write(&mut line, format_args!("permissions: network {}, hints {}", word(setting::AI_NETWORK), word(setting::AI_HINTS)))
                }
                (_, true) => core::fmt::write(&mut line, format_args!("{} started, got a priority hint", task)),
                (domovoy_user::event::ACCESS_DENIED, _) => core::fmt::write(&mut line, format_args!("{} was denied a request", task)),
                (domovoy_user::event::TASK_KILLED, _) => core::fmt::write(&mut line, format_args!("{} was stopped by the system", task)),
                _ => core::fmt::write(&mut line, format_args!("{} did something notable", task)),
            };
            let quiet = hinted || kind >= ai::BLOCKED;
            UI.draw(surface, 24, 428 + row as i32 * 22, if quiet { theme::MUTED } else { theme::ACCENT }, line.as_str());
        }
        if self.entries == 0 {
            UI.draw(surface, 24, 428, theme::MUTED, "Nothing yet.");
        }
        UI.draw(surface, 24, 528, theme::MUTED, "The system keeps working if the AI stops.");
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(window) = Window::open(WINDOWS, "Domovoy AI", WIDTH as usize, HEIGHT as usize) else {
        say!("cannot open a window");
        return 1;
    };
    let talk = Talk { typed: [0; QUESTION_BYTES], length: 0, last: [0; QUESTION_BYTES], last_length: 0, mail: None, asked: None, history: Vec::new(), scroll: Cell::new(0), total: Cell::new(0), follow: Cell::new(false) };
    let mut panel = Panel { counts: [0; 3], answered: None, journal: [0; ai::SHOWN], names: [[0; 16]; ai::SHOWN], entries: 0, allowed: setting::AI_ALL, talk };
    let mut reported = false;
    let mut asked_service = 0;
    loop {
        // Вопрос службе уходит без ожидания: зависшая служба панель не держит.
        // Раз в секунду хватает; чаще перерисовываем только набираемый текст.
        if time() - asked_service >= 100 || asked_service == 0 {
            asked_service = time();
            if let Some(reply) = derive(window.events, rights::SEND) {
                post_right(AI, ai::QUERY, reply);
                drop_right(reply);
            }
        }
        // Пришёл ли ответ модели.
        if let Some(since) = panel.talk.asked {
            let (state, text) = panel.talk.answer();
            let mut cut = text.len().min(72);
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            let done = match state {
                ai::mail::ANSWERED => {
                    say!("claude answered, {} bytes: {}", text.len(), &text[..cut]);
                    true
                }
                ai::mail::FAILED => {
                    say!("claude did not answer: {}", &text[..cut]);
                    true
                }
                _ if time() - since > MODEL_PATIENCE => {
                    say!("claude did not answer in time");
                    true
                }
                _ => false,
            };
            if done {
                panel.talk.asked = None;
                panel.talk.follow.set(true);
            }
        }
        panel.draw(&window.surface);
        if !window.show() {
            return 1;
        }
        timer(window.events, if panel.talk.asked.is_some() { 25 } else { 100 });
        loop {
            let Some(word) = receive(window.events) else { return 1 };
            if word >= note::BASE {
                break;
            }
            if word & ai::REPLY != 0 {
                let kind = (word >> 48 & 3) as usize;
                if kind == ai::ENTRY as usize && word & ai::MODE != 0 {
                    panel.allowed = word & setting::AI_ALL;
                    continue;
                }
                if kind == ai::ENTRY as usize && word & ai::NAME_PART != 0 {
                    // Часть имени программы к последней записи.
                    if let Some(name) = panel.entries.checked_sub(1).map(|last| &mut panel.names[last]) {
                        let part = (word >> 44 & 3) as usize * 5;
                        name[part..part + 5].copy_from_slice(&word.to_le_bytes()[..5]);
                    }
                    continue;
                }
                if kind == ai::ENTRY as usize && panel.entries < ai::SHOWN {
                    panel.journal[panel.entries] = word & ai::COUNT;
                    panel.names[panel.entries] = [0; 16];
                    panel.entries += 1;
                }
                if kind == ai::EVENTS as usize {
                    // Начало нового ответа: журнал придёт следом за числами.
                    panel.entries = 0;
                }
                if (1..=3).contains(&kind) {
                    panel.counts[kind - 1] = word & ai::COUNT;
                    panel.answered = Some(time());
                }
                if kind == ai::ALERTS as usize && !reported {
                    reported = true;
                    say!("ai service answered: {} events, {} hints", panel.counts[0], panel.counts[1]);
                }
                continue;
            }
            if word & event::CLOSED != 0 {
                return 0;
            }
            if word & event::KEY != 0 {
                let talk = &mut panel.talk;
                match char::from_u32((word & screen::SYMBOL) as u32).unwrap_or('?') {
                    // Esc закрывает панель.
                    '\u{1b}' => {
                        window.close();
                        return 0;
                    }
                    '\n' => talk.send(),
                    // Стрелки и листание двигают длинный ответ.
                    key @ (screen::key::UP | screen::key::DOWN | screen::key::PAGE_UP | screen::key::PAGE_DOWN) => {
                        let last = talk.total.get().saturating_sub(ANSWER_LINES);
                        let at = talk.scroll.get();
                        talk.scroll.set(
                            match key {
                                screen::key::UP => at.saturating_sub(1),
                                screen::key::DOWN => at + 1,
                                screen::key::PAGE_UP => at.saturating_sub(ANSWER_LINES - 1),
                                _ => at + ANSWER_LINES - 1,
                            }
                            .min(last),
                        );
                        if key == screen::key::PAGE_UP || key == screen::key::PAGE_DOWN {
                            say!("answer: showing from line {} of {}", talk.scroll.get() + 1, talk.total.get());
                        }
                    }
                    '\u{8}' => {
                        // Знак стираем целиком, сколько бы байтов он ни занимал.
                        talk.length = talk.length.saturating_sub(1);
                        while talk.length > 0 && talk.typed[talk.length] & 0xC0 == 0x80 {
                            talk.length -= 1;
                        }
                    }
                    key if key >= ' ' && talk.length + key.len_utf8() <= QUESTION_BYTES => {
                        talk.length += key.encode_utf8(&mut talk.typed[talk.length..]).len();
                    }
                    _ => {}
                }
                // Набранное показываем сразу, не дожидаясь таймера.
                break;
            }
        }
    }
}
