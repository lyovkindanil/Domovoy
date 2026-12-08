//! terminal — окно терминала: журнал системы и строка, которую набирает
//! пользователь.
//!
//! Обычная программа со своим окном. У неё есть право читать журнал системы
//! и право писать в канал оболочки: набранное в окне она передаёт оболочке,
//! а та выполняет команды и пишет ответы в журнал.
#![no_std]
#![no_main]

use domovoy_user::draw::{Rect, Surface};
use domovoy_user::screen::{event, Request};
use domovoy_user::text::MONO;
use domovoy_user::*;

/// Право открывать окна, журнал системы и канал оболочки.
const WINDOWS: u64 = 0;
const LOG: u64 = 1;
const KEYS: u64 = 2;

const WINDOW: u32 = 0x171B24;
const BORDER: u32 = 0x2C3442;
const TEXT: u32 = 0xECEEF2;
const MUTED: u32 = 0xA3ABB8;
const ACCENT: u32 = 0xF2A65A;
const GOOD: u32 = 0x6CCB8B;

/// Клетка терминала: шрифт с символами одной ширины.
const CELL_WIDTH: i32 = 9;
const CELL_HEIGHT: i32 = 19;
const COLUMNS: usize = 128;
const ROWS: usize = 64;

/// Содержимое терминала: последние строки журнала и набираемая строка.
struct Terminal {
    lines: [[char; COLUMNS]; ROWS],
    lengths: [usize; ROWS],
    /// Номер строки, в которую сейчас идёт вывод (по кругу).
    current: usize,
    input: [char; COLUMNS],
    input_length: usize,
    /// Начало знака UTF-8, который пришёл ещё не целиком.
    partial: [u8; 4],
    partial_length: usize,
}

static mut CONTENT: Terminal =
    Terminal { lines: [[' '; COLUMNS]; ROWS], lengths: [0; ROWS], current: 0, input: [' '; COLUMNS], input_length: 0, partial: [0; 4], partial_length: 0 };

impl Terminal {
    fn feed(&mut self, bytes: &[u8], columns: usize) {
        for &byte in bytes {
            // Журнал приходит в UTF-8: собираем знак из его байтов.
            let symbol = if byte < 0x80 {
                self.partial_length = 0;
                byte as char
            } else {
                if byte >= 0xC0 || self.partial_length == self.partial.len() {
                    self.partial_length = 0;
                }
                self.partial[self.partial_length] = byte;
                self.partial_length += 1;
                match core::str::from_utf8(&self.partial[..self.partial_length]).ok().and_then(|text| text.chars().next()) {
                    Some(symbol) => {
                        self.partial_length = 0;
                        symbol
                    }
                    None => continue,
                }
            };
            match symbol {
                '\r' => {}
                '\n' => self.new_line(),
                _ => {
                    if self.lengths[self.current] >= columns.min(COLUMNS) {
                        self.new_line();
                    }
                    let length = self.lengths[self.current];
                    self.lines[self.current][length] = symbol;
                    self.lengths[self.current] = length + 1;
                }
            }
        }
    }

    /// Перерисовать журнал и строку ввода на поверхности окна.
    fn draw(&self, surface: &Surface) {
        let (width, height) = (surface.width as i32, surface.height as i32);
        let columns = columns(surface);
        let rows = ((height - 12 - INPUT_HEIGHT) / CELL_HEIGHT) as usize;
        surface.fill(0, 0, width, height - INPUT_HEIGHT, WINDOW);
        for row in 0..rows {
            let line = (self.current + ROWS - (rows - 1 - row)) % ROWS;
            let text = &self.lines[line][..self.lengths[line].min(columns)];
            let begins = |start: &str| text.len() >= start.len() && text.iter().zip(start.chars()).all(|(&have, want)| have == want);
            let color = if begins("[ok]") || begins("domovoy: boot ok") {
                GOOD
            } else if begins("  [") {
                MUTED
            } else {
                TEXT
            };
            MONO.draw_chars(surface, 16, 10 + row as i32 * CELL_HEIGHT, color, text);
        }
        self.draw_input(surface);
    }

    /// Перерисовать только строку ввода. Возвращает её место на поверхности.
    fn draw_input(&self, surface: &Surface) -> Rect {
        let (width, y) = (surface.width as i32, surface.height as i32 - INPUT_HEIGHT);
        surface.fill(0, y, width, INPUT_HEIGHT, WINDOW);
        surface.fill(16, y, width - 32, 1, BORDER);
        let start = MONO.draw_bytes(surface, 16, y + 11, ACCENT, b"> ");
        let shown = &self.input[..self.input_length.min(columns(surface) - 3)];
        let end = MONO.draw_chars(surface, start, y + 11, TEXT, shown);
        // Курсор.
        surface.fill(end + 1, y + 11, CELL_WIDTH - 1, CELL_HEIGHT - 1, ACCENT);
        Rect::new(0, y, width, INPUT_HEIGHT)
    }

    fn new_line(&mut self) {
        self.current = (self.current + 1) % ROWS;
        self.lengths[self.current] = 0;
    }
}

/// Высота строки ввода внизу терминала.
const INPUT_HEIGHT: i32 = CELL_HEIGHT + 22;

/// Сколько символов помещается в строке терминала.
fn columns(surface: &Surface) -> usize {
    ((surface.width as i32 - 32) / CELL_WIDTH).clamp(4, COLUMNS as i32) as usize
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(request) = Request::new(WINDOWS) else { return 1 };
    // Окно занимает почти весь экран над панелью задач.
    let width = (request.screen_width.saturating_sub(80)).clamp(320, 34 + COLUMNS * CELL_WIDTH as usize);
    let height = request.screen_height.saturating_sub(176).max(160);
    let Some(mut window) = request.create("Terminal", width, height) else { return 1 };
    if !log_bind(LOG, window.events) {
        return 1;
    }
    let content = unsafe { &mut *(&raw mut CONTENT) };
    content.draw(&window.surface);
    window.show();
    say!("ready, {} columns", columns(&window.surface));

    let mut chunk = [0u8; 1024];
    while let Some(word) = receive(window.events) {
        if word >= note::BASE {
            if word & note::LOG != 0 {
                loop {
                    let count = log_read(LOG, &mut chunk);
                    content.feed(&chunk[..count], columns(&window.surface));
                    if count < chunk.len() {
                        break;
                    }
                }
                content.draw(&window.surface);
                window.show();
            }
            continue;
        }
        if word & event::RESIZE != 0 {
            // Окно развернули или вернули к прежнему размеру.
            if window.resize((word & 0xFFFF) as usize, (word >> 16 & 0xFFFF) as usize) {
                content.draw(&window.surface);
                window.show();
            }
            continue;
        }
        if word & event::KEY == 0 {
            continue;
        }
        // Набранное показываем в строке ввода и передаём оболочке.
        let key = word & screen::SYMBOL;
        post(KEYS, key);
        match char::from_u32(key as u32).unwrap_or('?') {
            '\n' => content.input_length = 0,
            '\u{8}' => content.input_length = content.input_length.saturating_sub(1),
            symbol if symbol >= ' ' && content.input_length < COLUMNS => {
                content.input[content.input_length] = symbol;
                content.input_length += 1;
            }
            _ => {}
        }
        let changed = content.draw_input(&window.surface);
        window.show_rows(changed.y, changed.height);
    }
    0
}
