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
/// Файл с настройками и программа, которой разрешено их менять.
const SETTINGS_FILE: &str = "settings.dat";
const SETTINGS_PROGRAM: &str = "settings";

const NAME: usize = 48;

struct Shell {
    shared: &'static mut [u8],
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
    fn ping(&mut self, text: &str) {
        let mut address = 0u64;
        let mut parts = 0;
        for part in text.split('.') {
            match part.parse::<u8>() {
                Ok(byte) => address = address << 8 | byte as u64,
                Err(_) => parts = 9,
            }
            parts += 1;
        }
        if parts != 4 {
            say!("usage: ping A.B.C.D");
            return;
        }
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
            "help" => say!("commands: help, ls, cat NAME, write NAME TEXT, run NAME, open NAME, repeat COUNT NAME, mem, stall, ping A.B.C.D"),
            "ls" => self.list(),
            "cat" => self.show(rest),
            "write" => match rest.split_once(' ') {
                Some((name, text)) => self.save(name, text.trim()),
                None => say!("usage: write NAME TEXT"),
            },
            "run" => self.run(rest, NONE),
            "open" => self.run(rest, Self::windows_for(rest)),
            "ping" => self.ping(rest),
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
    let mut shell = Shell { shared: unsafe { core::slice::from_raw_parts_mut(buffer, files::BUFFER_BYTES) }, ticks };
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
