//! shell — командная оболочка, первая версия.
//!
//! Читает символы, набранные в окне терминала, собирает из них строку и по
//! нажатию Enter выполняет команду. С файлами работает через файловую
//! службу, программы запускает с диска.
#![no_std]
#![no_main]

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
/// Файл с настройками и программа, которой разрешено их менять.
const SETTINGS_FILE: &str = "settings.dat";
const SETTINGS_PROGRAM: &str = "settings";

const NAME: usize = 48;

struct Shell {
    shared: &'static mut [u8],
    /// Общая память с сетевой службой, если сеть есть.
    net_shared: Option<&'static mut [u8]>,
    /// Собственный канал оболочки: по нему она ждёт по таймеру.
    ticks: u64,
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
        receive(FILES).filter(|&reply| reply != files::FAILED)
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
        if self.request(files::READ, 0, SETTINGS_FILE) != Some(2) {
            return;
        }
        let (zone, half_day) = (self.shared[files::DATA] as u64, self.shared[files::DATA + 1] as u64 & 1);
        send(SETTINGS, screen::SETTING | screen::setting::ZONE << 16 | zone);
        send(SETTINGS, screen::SETTING | screen::setting::HALF_DAY << 16 | half_day);
        say!("settings loaded from disk");
    }

    /// Служба экрана сообщила новые настройки: кладём их на диск.
    fn save_settings(&mut self, word: u64) {
        self.shared[files::DATA..files::DATA + 2].copy_from_slice(&[word as u8, (word >> 8 & 1) as u8]);
        match self.request(files::WRITE, 2, SETTINGS_FILE) {
            Some(_) => say!("settings saved"),
            None => say!("cannot save settings"),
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

    /// Отправить данные узлу через сетевую службу и дождаться ответа: он
    /// окажется в начале общей памяти. Возвращает его длину.
    fn transfer(shared: &mut [u8], kind: u64, address: u64, port: u16, data: &[u8]) -> Option<usize> {
        let length = data.len().min(255);
        shared[..length].copy_from_slice(&data[..length]);
        if !send(NET, kind << 56 | (length as u64) << 48 | (port as u64) << 32 | address) {
            return None;
        }
        let received = receive(NET_REPLIES).filter(|&received| received != net::FAILED)?;
        Some((received as usize).min(net::BUFFER_BYTES))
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
        let (Some(length), Some(shared)) = (net::dns::question(name, id, &mut question), self.net_shared.as_deref_mut()) else {
            say!("usage: resolve NAME");
            return;
        };
        let found = Self::transfer(shared, net::UDP, server, port, &question[..length])
            .and_then(|received| net::dns::answer(&shared[..received], id));
        match found {
            Some([a, b, c, d]) => say!("{} is {}.{}.{}.{}", name, a, b, c, d),
            None => say!("cannot resolve {}", name),
        }
    }

    /// Обмен данными с узлом по UDP или TCP: отправляем `data`, показываем
    /// начало ответа.
    fn exchange(&mut self, kind: u64, arguments: &str, data: &[u8]) {
        let mut parts = arguments.splitn(2, ' ');
        let target = parts.next().and_then(Self::address).zip(parts.next().and_then(|port| port.trim().parse::<u16>().ok()));
        let (Some((address, port)), Some(shared)) = (target, self.net_shared.as_deref_mut()) else {
            say!("usage: udp A.B.C.D PORT TEXT, fetch A.B.C.D PORT");
            return;
        };
        let name = if kind == net::UDP { "udp" } else { "tcp" };
        match Self::transfer(shared, kind, address, port, data) {
            Some(received) => {
                let answer = &shared[..received];
                let line = answer.split(|&byte| byte == b'\r' || byte == b'\n').next().unwrap_or(&[]);
                let shown = core::str::from_utf8(&line[..line.len().min(60)]).unwrap_or("not text");
                say!("{} answer, {} bytes: {}", name, received, shown);
            }
            _ => say!("{} exchange failed", name),
        }
    }

    fn ping(&mut self, text: &str) {
        let Some(address) = Self::address(text) else {
            say!("usage: ping A.B.C.D");
            return;
        };
        if !send(NET, net::PING << 56 | address) {
            say!("no network service");
            return;
        }
        match receive(NET_REPLIES) {
            Some(ticks) if ticks != net::FAILED => say!("{} answered in under {} ms", text, (ticks + 1) * 10),
            _ => say!("{} did not answer", text),
        }
    }

    fn execute(&mut self, line: &str) {
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        match command {
            "" => {}
            "help" => say!("commands: help, ls, cat NAME, write NAME TEXT, run NAME, open NAME, repeat COUNT NAME, mem, stall, ping A.B.C.D, udp A.B.C.D PORT TEXT, fetch A.B.C.D PORT, resolve NAME"),
            "ls" => self.list(),
            "cat" => self.show(rest),
            "write" => match rest.split_once(' ') {
                Some((name, text)) => self.save(name, text.trim()),
                None => say!("usage: write NAME TEXT"),
            },
            "run" => self.run(rest, NONE),
            "open" => self.run(rest, Self::windows_for(rest)),
            "ping" => self.ping(rest),
            "udp" => {
                let (target, text) = rest.match_indices(' ').nth(1).map_or((rest, ""), |(at, _)| (&rest[..at], &rest[at + 1..]));
                let mut data = [0u8; 255];
                let length = text.len().min(data.len());
                data[..length].copy_from_slice(&text.as_bytes()[..length]);
                self.exchange(net::UDP, target, &data[..length]);
            }
            "resolve" => self.resolve(rest),
            "fetch" => self.exchange(net::TCP, rest, b"GET / HTTP/1.0\r\nHost: domovoy\r\n\r\n"),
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
    let net_shared = memory_map(NET_BUFFER).map(|memory| unsafe { core::slice::from_raw_parts_mut(memory, net::BUFFER_BYTES) });
    let mut shell =
        Shell { shared: unsafe { core::slice::from_raw_parts_mut(buffer, files::BUFFER_BYTES) }, net_shared, ticks };
    say!("ready, type help and press enter");
    shell.load_settings();

    let mut line = [0u8; 96];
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
        match key as u8 {
            b'\n' => {
                let text = core::str::from_utf8(&line[..length]).unwrap_or("").trim();
                say!("= {}", text);
                shell.execute(text);
                length = 0;
            }
            8 => length = length.saturating_sub(1),
            symbol if length < line.len() => {
                line[length] = symbol;
                length += 1;
            }
            _ => {}
        }
    }
    0
}
