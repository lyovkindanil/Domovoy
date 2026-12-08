//! shell — командная оболочка, первая версия.
//!
//! Читает символы, набранные в окне терминала, собирает из них строку и по
//! нажатию Enter выполняет команду. С файлами работает через файловую
//! службу, программы запускает с диска.
#![no_std]
#![no_main]

use domovoy_user::screen::setting;
use domovoy_user::*;

const FILES: u64 = 0;
const BUFFER: u64 = 1;
const KEYS: u64 = 2;
const LAUNCHER: u64 = 3;
const NET: u64 = 4;
const NET_REPLIES: u64 = 5;
/// Право открывать окна: оболочка передаёт его программам, запущенным
/// командой open.
const WINDOWS: u64 = 6;
/// Право на настройки системы: оболочка возвращает по нему сохранённые
/// настройки и передаёт его только программе настроек.
const SETTINGS: u64 = 7;
/// Право спрашивать службу Domovoy AI и программа, которой оно выдаётся
/// вместе с правом на окна.
const AI: u64 = 8;
const AI_PROGRAM: &str = "assistant";
/// Общая память с сетевой службой: данные UDP и TCP.
const NET_BUFFER: u64 = 9;
/// Программа, которая говорит с моделью ИИ по защищённому соединению:
/// право просить её и общая с ней память.
const MODEL: u64 = 10;
const MODEL_BUFFER: u64 = 11;
/// Канал, в который файловая служба присылает ответы.
const FILES_REPLIES: u64 = 12;
/// Право сообщать службе ИИ, что ей разрешено.
const AI_CONTROL: u64 = 13;
/// Право разрешать и запрещать ядру подсказки ИИ.
const AI_BUS: u64 = 14;
/// Право назначать службу Linux надзирателем: с ним запускаются программы Linux.
const LINUX: u64 = 15;
/// Файл с доверенным сертификатом: им должны быть подписаны узлы.
const AUTHORITY_FILE: &str = "ca.der";
/// Ключ доступа к модели Claude. Лежит только на зашифрованном диске.
const KEY_FILE: &str = "claude.key";
/// Файл с настройками и программа, которой разрешено их менять.
const SETTINGS_FILE: &str = "settings.dat";
const SETTINGS_PROGRAM: &str = "settings";

const NAME: usize = 48;

struct Shell {
    shared: &'static mut [u8],
    /// Сетевая служба, если сеть есть.
    network: Option<net::Client>,
    /// Собственный канал оболочки: по нему она ждёт по таймеру.
    ticks: u64,
    /// Что разрешено Domovoy AI (биты `setting::AI_*`).
    allowed: u64,
    /// Узел модели, если он назван явно (для проверок): адрес, порт, имя.
    target: Option<(u64, u16, [u8; 64], usize)>,
}

impl Shell {
    /// Положить имя файла в общую память и отправить запрос службе.
    fn request(&mut self, action: u64, argument: u64, name: &str) -> Option<u64> {
        if name.is_empty() || name.len() > NAME {
            return None;
        }
        self.shared[..NAME].fill(0);
        self.shared[..name.len()].copy_from_slice(name.as_bytes());
        self.ask(action, argument)
    }

    fn ask(&mut self, action: u64, argument: u64) -> Option<u64> {
        if !send(FILES, action << 56 | argument) {
            return None;
        }
        receive(FILES_REPLIES).filter(|&reply| reply != files::FAILED)
    }

    /// Право, с которым программа открывает окна: у программы настроек оно
    /// особое, у остальных — обычное.
    fn windows_for(name: &str) -> u64 {
        match name {
            SETTINGS_PROGRAM => SETTINGS,
            AI_PROGRAM => two_rights(WINDOWS, AI),
            _ => WINDOWS,
        }
    }

    /// Вернуть настройки, сохранённые на диске в прошлый раз.
    fn load_settings(&mut self) {
        let Some(length @ 2..=3) = self.request(files::READ, 0, SETTINGS_FILE) else { return };
        let (zone, half_day) = (self.shared[files::DATA] as u64, self.shared[files::DATA + 1] as u64 & 1);
        // Старый файл без третьего байта: ИИ разрешено всё, как было.
        self.allowed = if length == 3 { self.shared[files::DATA + 2] as u64 & setting::AI_ALL } else { setting::AI_ALL };
        send(SETTINGS, screen::SETTING | setting::AI << 16 | self.allowed);
        post(AI_CONTROL, ai::PERMISSIONS | self.allowed);
        hints_allow(AI_BUS, self.allowed & setting::AI_HINTS != 0);
        send(SETTINGS, screen::SETTING | screen::setting::ZONE << 16 | zone);
        send(SETTINGS, screen::SETTING | screen::setting::HALF_DAY << 16 | half_day);
        say!("settings loaded from disk");
    }

    /// Служба экрана сообщила новые настройки: кладём их на диск.
    fn save_settings(&mut self, word: u64) {
        let allowed = word >> 9 & setting::AI_ALL;
        self.shared[files::DATA..files::DATA + 3].copy_from_slice(&[word as u8, (word >> 8 & 1) as u8, allowed as u8]);
        match self.request(files::WRITE, 3, SETTINGS_FILE) {
            Some(_) => say!("settings saved"),
            None => say!("cannot save settings"),
        }
        if allowed != self.allowed {
            // Разрешения ИИ изменились: сообщаем службе ИИ и программе,
            // которая говорит с моделью по сети.
            let network = (allowed ^ self.allowed) & setting::AI_NETWORK != 0;
            self.allowed = allowed;
            post(AI_CONTROL, ai::PERMISSIONS | allowed);
            // Запрет подсказок соблюдает само ядро.
            hints_allow(AI_BUS, allowed & setting::AI_HINTS != 0);
            if network {
                self.configure("", false);
                say!("local-only mode is {}", if allowed & setting::AI_NETWORK == 0 { "on" } else { "off" });
            }
        }
    }

    fn list(&mut self) {
        let mut count = 0;
        for index in 0.. {
            match self.ask(files::ENTRY, index) {
                Some(files::EMPTY) => {}
                Some(size) => {
                    let length = self.shared[..NAME].iter().position(|&byte| byte == 0).unwrap_or(NAME);
                    say!("  {} ({} bytes)", core::str::from_utf8(&self.shared[..length]).unwrap_or("?"), size);
                    count += 1;
                }
                None => break,
            }
        }
        say!("{} files", count);
    }

    fn show(&mut self, name: &str) {
        match self.request(files::READ, 0, name) {
            Some(size) => {
                // Показываем начало файла, если это текст.
                let shown = (size as usize).min(72);
                match core::str::from_utf8(&self.shared[files::DATA..files::DATA + shown]) {
                    Ok(text) => say!("{}: {}", name, text.trim_end()),
                    Err(_) => say!("{}: {} bytes, not text", name, size),
                }
            }
            None => say!("no such file: {}", name),
        }
    }

    fn save(&mut self, name: &str, text: &str) {
        self.shared[files::DATA..files::DATA + text.len()].copy_from_slice(text.as_bytes());
        match self.request(files::WRITE, text.len() as u64, name) {
            Some(_) => say!("saved {} ({} bytes), encrypted on disk", name, text.len()),
            None => say!("cannot save {}", name),
        }
        // Новый ключ сразу сообщаем программе, которая говорит с моделью.
        if name == KEY_FILE {
            self.configure("", false);
        }
    }

    /// Запустить программу с диска. Если `passed` не `NONE`, программа
    /// получает это право, иначе — никаких.
    fn run(&mut self, name: &str, passed: u64) {
        let Some(size) = self.request(files::READ, 0, name) else {
            say!("no such program: {}", name);
            return;
        };
        // Ядро загружает программу прямо из общей памяти, начиная с её начала.
        self.shared.copy_within(files::DATA..files::DATA + size as usize, 0);
        match spawn_image(LAUNCHER, BUFFER, size, name, passed) {
            Some(_) => say!("started {} from disk ({} bytes)", name, size),
            None => say!("cannot start {}: not a program", name),
        }
    }

    /// Запустить программу Linux: тот же файл, что работает в Linux, без
    /// изменений. Её системные вызовы разбирает служба Linux.
    fn foreign(&mut self, name: &str) {
        let Some(size) = self.request(files::READ, 0, name) else {
            say!("no such program: {}", name);
            return;
        };
        self.shared.copy_within(files::DATA..files::DATA + size as usize, 0);
        match guest::spawn(LAUNCHER, BUFFER, size, name, LINUX) {
            Some(_) => say!("started the Linux program {} from disk ({} bytes)", name, size),
            None => say!("cannot start {}: not a Linux program Domovoy can run", name),
        }
    }

    /// Запустить программу много раз подряд: так проверяется, что система
    /// возвращает себе память и место завершённых программ.
    fn repeat(&mut self, arguments: &str) {
        let Some((count, name)) = arguments.split_once(' ') else {
            say!("usage: repeat COUNT NAME");
            return;
        };
        let count = count.parse::<u32>().unwrap_or(0).min(1000);
        let Some(size) = self.request(files::READ, 0, name.trim()) else {
            say!("no such program: {}", name);
            return;
        };
        self.shared.copy_within(files::DATA..files::DATA + size as usize, 0);
        let mut started = 0;
        for _ in 0..count {
            if spawn_image(LAUNCHER, BUFFER, size, name.trim(), NONE).is_some() {
                started += 1;
            }
            // Даём программе отработать и завершиться.
            timer(self.ticks, 3);
            receive(self.ticks);
        }
        say!("started {} {} times out of {}", name.trim(), started, count);
    }

    /// Проверить связь с узлом по адресу вида 10.0.2.2.
    /// Разобрать адрес вида 10.0.2.2.
    fn address(text: &str) -> Option<u64> {
        let mut address = 0u64;
        let mut parts = 0;
        for part in text.split('.') {
            address = address << 8 | part.parse::<u8>().ok()? as u64;
            parts += 1;
        }
        (parts == 4).then_some(address)
    }

    /// Узнать адрес узла по имени. Сервер имён можно указать: `resolve
    /// NAME A.B.C.D PORT`, иначе спрашиваем тот, что даёт сеть.
    fn resolve(&mut self, arguments: &str) {
        let mut parts = arguments.split(' ');
        let name = parts.next().unwrap_or("");
        let server = parts.next().and_then(Self::address).unwrap_or(net::dns::SERVER);
        let port = parts.next().and_then(|port| port.parse::<u16>().ok()).unwrap_or(net::dns::PORT);
        let id = time() as u16 ^ 0x5A5A;
        let mut question = [0u8; 255];
        let (Some(length), Some(network)) = (net::dns::question(name, id, &mut question), self.network.as_mut()) else {
            say!("usage: resolve NAME");
            return;
        };
        let found = network.datagram(server, port, &question[..length]).and_then(|reply| net::dns::answer(reply, id));
        match found {
            Some([a, b, c, d]) => say!("{} is {}.{}.{}.{}", name, a, b, c, d),
            None => say!("cannot resolve {}", name),
        }
    }

    /// Проверить защищённое соединение: `tls A.B.C.D PORT NAME`. Узел должен
    /// предъявить сертификат на это имя, подписанный доверенным центром.
    fn secure(&mut self, arguments: &str) {
        let (target, name) = arguments.match_indices(' ').nth(1).map_or((arguments, ""), |(at, _)| (&arguments[..at], arguments[at + 1..].trim()));
        let Some((address, port)) = Self::target(target) else {
            say!("usage: tls A.B.C.D PORT NAME");
            return;
        };
        match self.model(model::CHECK, address, port, name, "", "", 2000, true) {
            Some((word, shared)) if word & model::DONE != 0 => {
                let line = &shared[..(word & 0xFFF) as usize];
                say!("tls answer: {}", core::str::from_utf8(line).unwrap_or("not text"));
            }
            Some((word, _)) => say!("tls failed at step {} ({})", word & 0xF, name),
            None => {}
        }
    }

    /// Задать вопрос модели Claude: `ask ВОПРОС`. Ключ доступа лежит на
    /// зашифрованном диске в файле `claude.key`. Для проверок узел можно
    /// назвать явно: `askat A.B.C.D PORT NAME ВОПРОС`.
    fn question(&mut self, target: Option<(u64, u16, &str)>, question: &str) {
        let Some(length) = self.request(files::READ, 0, KEY_FILE).filter(|&length| length > 0 && (length as usize) < model::KEY_BYTES) else {
            say!("no access key on disk: save it with: write {} KEY", KEY_FILE);
            return;
        };
        let mut key = [0u8; model::KEY_BYTES];
        key[..length as usize].copy_from_slice(&self.shared[files::DATA..files::DATA + length as usize]);
        let key = core::str::from_utf8(&key[..length as usize]).unwrap_or("").trim();
        let (address, port, name) = match target {
            Some(target) => target,
            None => {
                // Адрес узла модели узнаём по имени.
                let id = time() as u16 ^ 0xA5A5;
                let mut asked = [0u8; 255];
                let found = net::dns::question(model::HOST, id, &mut asked).zip(self.network.as_mut()).and_then(|(length, network)| {
                    network.datagram(net::dns::SERVER, net::dns::PORT, &asked[..length]).and_then(|reply| net::dns::answer(reply, id))
                });
                let Some(found) = found else {
                    say!("cannot resolve {}", model::HOST);
                    return;
                };
                (u32::from_be_bytes(found) as u64, model::PORT, model::HOST)
            }
        };
        match self.model(model::ASK, address, port, name, key, question, 12000, true) {
            Some((word, shared)) if word & model::DONE != 0 => {
                // В журнал идёт начало и конец ответа; целиком он лежит в общей памяти.
                let answer = core::str::from_utf8(&shared[..(word & 0xFFFF) as usize]).unwrap_or("not text");
                say!("claude answered, {} bytes", answer.len());
                let mut cut = answer.len().min(96);
                while !answer.is_char_boundary(cut) {
                    cut -= 1;
                }
                say!("claude: {}", &answer[..cut]);
                if answer.len() > cut {
                    let mut tail = answer.len() - 48.min(answer.len() - cut);
                    while !answer.is_char_boundary(tail) {
                        tail += 1;
                    }
                    say!("claude: ...{}", &answer[tail..]);
                }
            }
            Some((word, shared)) if word & 0xFF == model::STEP_REFUSED => {
                let told = &shared[..(word >> 8 & 0xFFFF) as usize];
                let told = core::str::from_utf8(told).unwrap_or("not text");
                let mut cut = told.len().min(100);
                while !told.is_char_boundary(cut) {
                    cut -= 1;
                }
                say!("claude refused: {}", &told[..cut]);
            }
            Some((word, _)) if word & 0xFF == model::STEP_LOCAL => say!("claude: local-only mode is on, nothing was sent"),
            Some((word, _)) => say!("claude: failed at step {}", word & 0xF),
            None => {}
        }
    }

    /// Сообщить программе, которая говорит с моделью, всё нужное для
    /// вопросов из панели Domovoy AI: доверенные сертификаты и ключ с диска.
    /// Узел можно назвать явно (для проверок): `model A.B.C.D PORT NAME`.
    fn configure(&mut self, arguments: &str, loud: bool) {
        let mut parts = arguments.splitn(3, ' ');
        let target = parts.next().and_then(Self::address).zip(parts.next().and_then(|port| port.parse::<u16>().ok())).zip(parts.next());
        if let Some(((address, port), name)) = target {
            let mut stored = [0u8; 64];
            let length = name.len().min(63);
            stored[..length].copy_from_slice(&name.as_bytes()[..length]);
            self.target = Some((address, port, stored, length));
        }
        let (address, port, stored, length) = self.target.unwrap_or((0, model::PORT, [0; 64], 0));
        let name = core::str::from_utf8(&stored[..length]).unwrap_or("");
        // Режим «только локально» уходит вместе с остальным (на месте вопроса).
        let mode = if self.allowed & setting::AI_NETWORK == 0 { "\u{1}" } else { "" };
        let mut key = [0u8; model::KEY_BYTES];
        let length = self.request(files::READ, 0, KEY_FILE).map_or(0, |length| length as usize).min(model::KEY_BYTES - 1);
        key[..length].copy_from_slice(&self.shared[files::DATA..files::DATA + length]);
        let key = core::str::from_utf8(&key[..length]).unwrap_or("").trim();
        let ready = !key.is_empty();
        match self.model(model::CONFIGURE, address, port, name, key, mode, 500, loud) {
            Some(_) if loud || ready => say!("model service configured, access key {}", if ready { "found" } else { "missing" }),
            _ => {}
        }
    }

    /// Передать просьбу программе, которая говорит с моделью, и дождаться
    /// ответа. Возвращает слово ответа и общую с ней память.
    fn model(&mut self, kind: u64, address: u64, port: u16, name: &str, key: &str, question: &str, patience: u64, loud: bool) -> Option<(u64, &'static [u8])> {
        let Some(buffer) = memory_map(MODEL_BUFFER) else {
            if loud {
                say!("no connection to the model service");
            }
            return None;
        };
        let shared = unsafe { core::slice::from_raw_parts_mut(buffer, model::BUFFER_BYTES) };
        let Some(length) = self.request(files::READ, 0, AUTHORITY_FILE).map(|length| length as usize).filter(|&length| length <= model::ROOTS_BYTES) else {
            if loud {
                say!("no trusted certificates on disk ({})", AUTHORITY_FILE);
            }
            return None;
        };
        shared[..model::ROOTS_AT].fill(0);
        shared[model::ROOTS_AT..model::ROOTS_AT + length].copy_from_slice(&self.shared[files::DATA..files::DATA + length]);
        for (at, limit, text) in [
            (model::NAME_AT, model::NAME_BYTES, name),
            (model::KEY_AT, model::KEY_BYTES, key),
            (model::QUESTION_AT, model::QUESTION_BYTES, question),
        ] {
            let mut cut = text.len().min(limit - 1);
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            shared[at..at + cut].copy_from_slice(&text.as_bytes()[..cut]);
        }
        let reply = derive(self.ticks, rights::SEND)?;
        post_right(MODEL, model::request(kind, length, port, address), reply);
        drop_right(reply);
        // Ждём ответа, но не вечно.
        timer(self.ticks, patience);
        let answer = receive(self.ticks).filter(|&word| word < note::BASE);
        timer(self.ticks, 0);
        if answer.is_none() {
            say!("no answer from the model service");
        }
        answer.map(|word| (word, &*shared))
    }

    /// Адрес и порт из строки вида `10.0.2.2 80`.
    fn target(arguments: &str) -> Option<(u64, u16)> {
        let (address, port) = arguments.split_once(' ')?;
        Self::address(address).zip(port.trim().parse::<u16>().ok())
    }

    /// Отправить узлу датаграмму UDP и показать ответ.
    fn datagram(&mut self, arguments: &str) {
        let (target, text) = arguments.match_indices(' ').nth(1).map_or((arguments, ""), |(at, _)| (&arguments[..at], &arguments[at + 1..]));
        let (Some((address, port)), Some(network)) = (Self::target(target), self.network.as_mut()) else {
            say!("usage: udp A.B.C.D PORT TEXT");
            return;
        };
        match network.datagram(address, port, text.as_bytes()) {
            Some(answer) => {
                let shown = core::str::from_utf8(&answer[..answer.len().min(60)]).unwrap_or("not text");
                say!("udp answer, {} bytes: {}", answer.len(), shown);
            }
            None => say!("udp exchange failed"),
        }
    }

    /// Открыть соединение TCP, запросить страницу и показать, что пришло.
    fn fetch(&mut self, arguments: &str) {
        let (Some((address, port)), Some(network)) = (Self::target(arguments), self.network.as_mut()) else {
            say!("usage: fetch A.B.C.D PORT");
            return;
        };
        if !network.connect(address, port) || !network.send(b"GET / HTTP/1.0\r\nHost: domovoy\r\n\r\n") {
            network.close();
            say!("tcp exchange failed");
            return;
        }
        // Читаем, пока узел не закроет соединение; запоминаем первую строку.
        let (mut total, mut first, mut length) = (0, [0u8; 60], 0);
        while let Some(data) = network.receive(net::BUFFER_BYTES).filter(|data| !data.is_empty()) {
            if total == 0 {
                let line = data.split(|&byte| byte == b'\r' || byte == b'\n').next().unwrap_or(&[]);
                length = line.len().min(first.len());
                first[..length].copy_from_slice(&line[..length]);
            }
            total += data.len();
        }
        network.close();
        say!("tcp answer, {} bytes: {}", total, core::str::from_utf8(&first[..length]).unwrap_or("not text"));
    }

    fn ping(&mut self, text: &str) {
        let (Some(address), Some(network)) = (Self::address(text), self.network.as_mut()) else {
            say!("usage: ping A.B.C.D");
            return;
        };
        match network.ping(address) {
            Some(ticks) => say!("{} answered in under {} ms", text, (ticks + 1) * 10),
            None => say!("{} did not answer", text),
        }
    }

    fn execute(&mut self, line: &str) {
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        match command {
            "" => {}
            "help" => say!("commands: help, ls, cat NAME, write NAME TEXT, run NAME, open NAME, linux NAME, repeat COUNT NAME, mem, stall, ping A.B.C.D, udp A.B.C.D PORT TEXT, fetch A.B.C.D PORT, resolve NAME, tls A.B.C.D PORT NAME, ask QUESTION, model"),
            "ls" => self.list(),
            "cat" => self.show(rest),
            "write" => match rest.split_once(' ') {
                Some((name, text)) => self.save(name, text.trim()),
                // Без текста файл становится пустым: так стирают, например, ключ.
                None if !rest.is_empty() => self.save(rest, ""),
                None => say!("usage: write NAME TEXT"),
            },
            "run" => self.run(rest, NONE),
            "linux" => self.foreign(rest),
            "open" => self.run(rest, Self::windows_for(rest)),
            "ping" => self.ping(rest),
            "udp" => self.datagram(rest),
            "resolve" => self.resolve(rest),
            "fetch" => self.fetch(rest),
            "tls" => self.secure(rest),
            "ask" => self.question(None, rest),
            "model" => self.configure(rest, true),
            "askat" => {
                let mut parts = rest.splitn(4, ' ');
                let address = parts.next().and_then(Self::address);
                let port = parts.next().and_then(|port| port.parse::<u16>().ok());
                match (address, port, parts.next(), parts.next()) {
                    (Some(address), Some(port), Some(name), Some(question)) => self.question(Some((address, port, name)), question),
                    _ => say!("usage: askat A.B.C.D PORT NAME QUESTION"),
                }
            }
            "repeat" => self.repeat(rest),
            "mem" => say!("memory in use: {} KiB", memory_in_use()),
            // Проверка сторожа: служба ИИ «зависает», ядро её перезапускает.
            "stall" => {
                post(AI, ai::STALL);
            }
            _ => say!("unknown command: {} (try help)", command),
        }
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(buffer) = memory_map(BUFFER) else { return 1 };
    let Some(ticks) = endpoint_create() else { return 1 };
    let network = net::Client::new(NET, NET_REPLIES, NET_BUFFER);
    let mut shell =
        Shell { shared: unsafe { core::slice::from_raw_parts_mut(buffer, files::BUFFER_BYTES) }, network, ticks, allowed: setting::AI_ALL, target: None };
    say!("ready, type help and press enter");
    shell.load_settings();
    shell.configure("", false);

    let mut line = [0u8; 192];
    let mut length = 0;
    while let Some(key) = receive(KEYS) {
        if key & screen::LAUNCH != 0 {
            // Программу выбрали в меню «Пуск»: запускаем её с правом на окна.
            if let Some(name) = screen::PROGRAMS.get((key & 0xFF) as usize) {
                shell.run(name, Shell::windows_for(name));
            }
            continue;
        }
        if key & screen::SAVE != 0 {
            shell.save_settings(key);
            continue;
        }
        match char::from_u32(key as u32).unwrap_or('?') {
            '\n' => {
                let text = core::str::from_utf8(&line[..length]).unwrap_or("").trim();
                // Ключ доступа в журнал не попадает.
                match text.strip_prefix("write claude.key ") {
                    Some(_) => say!("= write claude.key ***"),
                    None => say!("= {}", text),
                }
                shell.execute(text);
                length = 0;
            }
            '\u{8}' => {
                // Стираем знак целиком: в UTF-8 он может занимать несколько байтов.
                length = length.saturating_sub(1);
                while length > 0 && line[length] & 0xC0 == 0x80 {
                    length -= 1;
                }
            }
            symbol if symbol >= ' ' && length + symbol.len_utf8() <= line.len() => {
                length += symbol.encode_utf8(&mut line[length..]).len();
            }
            _ => {}
        }
    }
    0
}
