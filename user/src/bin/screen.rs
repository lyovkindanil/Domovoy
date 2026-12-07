//! screen — служба экрана, первая версия.
//!
//! Забирает экран у ядра и рисует рабочий стол: фон, панель задач и окно
//! терминала. В терминале виден журнал системы (в него пишут все программы)
//! и строка, которую сейчас набирает пользователь. Окна других программ,
//! мышь и настоящие шрифты появятся следующими шагами.
#![no_std]
#![no_main]

use domovoy_user::font::{glyph, GLYPH_HEIGHT, GLYPH_WIDTH};
use domovoy_user::*;

const SCREEN: u64 = 0;
const INBOX: u64 = 1;

// Цвета из прототипа оболочки: тёмная тема с янтарным акцентом.
const DESKTOP_TOP: u32 = 0x161B26;
const DESKTOP_BOTTOM: u32 = 0x0B0E14;
const PANEL: u32 = 0x1B212C;
const WINDOW: u32 = 0x0D1017;
const TITLE: u32 = 0x232A37;
const BORDER: u32 = 0x343D4D;
const TEXT: u32 = 0xE6E8EC;
const MUTED: u32 = 0x8A93A3;
const ACCENT: u32 = 0xF2A65A;
const GOOD: u32 = 0x6CCB8B;

const SCALE: usize = 2;
const CELL_WIDTH: usize = (GLYPH_WIDTH + 1) * SCALE;
const CELL_HEIGHT: usize = (GLYPH_HEIGHT + 2) * SCALE;
const PANEL_HEIGHT: usize = 52;
const TITLE_HEIGHT: usize = 36;
const COLUMNS: usize = 96;
const ROWS: usize = 64;

struct Canvas {
    memory: ScreenMemory,
}

impl Canvas {
    fn native(&self, color: u32) -> u32 {
        if self.memory.bgr {
            color
        } else {
            (color & 0xFF) << 16 | (color & 0xFF00) | (color >> 16 & 0xFF)
        }
    }

    fn fill(&self, x: usize, y: usize, width: usize, height: usize, color: u32) {
        let color = self.native(color);
        for row in y..(y + height).min(self.memory.height) {
            for column in x..(x + width).min(self.memory.width) {
                unsafe { self.memory.pixels.add(row * self.memory.stride + column).write_volatile(color) };
            }
        }
    }

    fn text(&self, x: usize, y: usize, scale: usize, color: u32, text: &[u8]) {
        for (position, &symbol) in text.iter().enumerate() {
            let left = x + position * (GLYPH_WIDTH + 1) * scale;
            for (row, bits) in glyph(symbol).iter().enumerate() {
                for column in 0..GLYPH_WIDTH {
                    if bits >> (GLYPH_WIDTH - 1 - column) & 1 == 1 {
                        self.fill(left + column * scale, y + row * scale, scale, scale, color);
                    }
                }
            }
        }
    }
}

/// Содержимое терминала: последние строки журнала и набираемая строка.
struct Terminal {
    lines: [[u8; COLUMNS]; ROWS],
    lengths: [usize; ROWS],
    /// Номер строки, в которую сейчас идёт вывод (по кругу).
    current: usize,
    input: [u8; COLUMNS],
    input_length: usize,
}

static mut TERMINAL: Terminal =
    Terminal { lines: [[0; COLUMNS]; ROWS], lengths: [0; ROWS], current: 0, input: [0; COLUMNS], input_length: 0 };

impl Terminal {
    fn feed(&mut self, bytes: &[u8], columns: usize) {
        for &byte in bytes {
            match byte {
                b'\r' => {}
                b'\n' => self.new_line(),
                _ => {
                    if self.lengths[self.current] >= columns.min(COLUMNS) {
                        self.new_line();
                    }
                    let length = self.lengths[self.current];
                    self.lines[self.current][length] = byte;
                    self.lengths[self.current] = length + 1;
                }
            }
        }
    }

    fn new_line(&mut self) {
        self.current = (self.current + 1) % ROWS;
        self.lengths[self.current] = 0;
    }
}

struct Desktop {
    canvas: Canvas,
    /// Окно терминала: положение и размеры.
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

impl Desktop {
    fn columns(&self) -> usize {
        ((self.width - 32) / CELL_WIDTH).min(COLUMNS)
    }

    fn rows(&self) -> usize {
        (self.height - TITLE_HEIGHT - 24 - CELL_HEIGHT - 12) / CELL_HEIGHT
    }

    /// Нарисовать всё, что не меняется: фон, панель, рамку окна.
    fn draw_frame(&self) {
        let (width, height) = (self.canvas.memory.width, self.canvas.memory.height);
        // Фон плавно темнеет книзу.
        for band in 0..32 {
            let mix = |from: u32, to: u32, shift: u32| {
                let (from, to) = ((from >> shift & 0xFF) as usize, (to >> shift & 0xFF) as usize);
                ((from * (31 - band) + to * band) / 31) as u32
            };
            let color = mix(DESKTOP_TOP, DESKTOP_BOTTOM, 16) << 16
                | mix(DESKTOP_TOP, DESKTOP_BOTTOM, 8) << 8
                | mix(DESKTOP_TOP, DESKTOP_BOTTOM, 0);
            self.canvas.fill(0, band * height / 32, width, height / 32 + 1, color);
        }

        // Панель задач внизу: кнопка системы и значок открытого терминала.
        let panel = height - PANEL_HEIGHT;
        self.canvas.fill(0, panel, width, PANEL_HEIGHT, PANEL);
        self.canvas.fill(0, panel, width, 1, BORDER);
        self.canvas.fill(16, panel + 10, 128, 32, ACCENT);
        self.canvas.text(32, panel + 19, 2, 0x1A1206, b"Domovoy");
        self.canvas.fill(160, panel + 10, 132, 32, TITLE);
        self.canvas.text(176, panel + 19, 2, TEXT, b"Terminal");
        self.canvas.fill(160, panel + 46, 132, 3, ACCENT);

        // Окно терминала: тень, рамка, заголовок с кнопками, как в Windows.
        self.canvas.fill(self.left + 8, self.top + 10, self.width, self.height, 0x07090D);
        self.canvas.fill(self.left - 1, self.top - 1, self.width + 2, self.height + 2, BORDER);
        self.canvas.fill(self.left, self.top, self.width, TITLE_HEIGHT, TITLE);
        self.canvas.text(self.left + 16, self.top + 11, 2, TEXT, b"Terminal");
        let buttons = self.left + self.width - 108;
        self.canvas.text(buttons + 8, self.top + 11, 2, MUTED, b"_");
        self.canvas.fill(buttons + 44, self.top + 12, 12, 12, MUTED);
        self.canvas.fill(buttons + 46, self.top + 14, 8, 8, TITLE);
        self.canvas.text(buttons + 80, self.top + 11, 2, MUTED, b"x");
    }

    /// Перерисовать содержимое терминала.
    fn draw_text(&self, terminal: &Terminal) {
        let (rows, columns) = (self.rows(), self.columns());
        let body = self.top + TITLE_HEIGHT;
        self.canvas.fill(self.left, body, self.width, self.height - TITLE_HEIGHT - CELL_HEIGHT - 20, WINDOW);
        for row in 0..rows {
            let line = (terminal.current + ROWS - (rows - 1 - row)) % ROWS;
            let text = &terminal.lines[line][..terminal.lengths[line].min(columns)];
            let color = if text.starts_with(b"[ok]") || text.starts_with(b"domovoy: boot ok") {
                GOOD
            } else if text.starts_with(b"  [") {
                MUTED
            } else {
                TEXT
            };
            self.canvas.text(self.left + 16, body + 12 + row * CELL_HEIGHT, SCALE, color, text);
        }
        self.draw_input(terminal);
    }

    /// Перерисовать строку ввода под журналом.
    fn draw_input(&self, terminal: &Terminal) {
        let y = self.top + self.height - CELL_HEIGHT - 20;
        self.canvas.fill(self.left, y, self.width, CELL_HEIGHT + 20, WINDOW);
        self.canvas.fill(self.left + 16, y, self.width - 32, 1, BORDER);
        self.canvas.text(self.left + 16, y + 12, SCALE, ACCENT, b">");
        let shown = &terminal.input[..terminal.input_length.min(self.columns() - 3)];
        self.canvas.text(self.left + 16 + 2 * CELL_WIDTH, y + 12, SCALE, TEXT, shown);
        // Курсор.
        self.canvas.fill(self.left + 16 + (2 + shown.len()) * CELL_WIDTH, y + 10, CELL_WIDTH - 2, CELL_HEIGHT - 2, ACCENT);
    }

    /// Время работы системы в правом углу панели задач.
    fn draw_clock(&self) {
        let (width, height) = (self.canvas.memory.width, self.canvas.memory.height);
        let seconds = time() / 100;
        let mut text = Line::new();
        let _ = core::fmt::write(
            &mut text,
            format_args!("up {:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60),
        );
        self.canvas.fill(width - 180, height - PANEL_HEIGHT + 10, 164, 32, PANEL);
        self.canvas.text(width - 172, height - PANEL_HEIGHT + 19, 2, MUTED, text.as_str().as_bytes());
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(memory) = screen_take(SCREEN) else { return 1 };
    if memory.width < 640 || memory.height < 480 || !log_bind(SCREEN, INBOX) {
        return 1;
    }
    let (width, height) = (memory.width, memory.height);
    let desktop = Desktop {
        canvas: Canvas { memory },
        left: 40,
        top: 32,
        width: (width - 80).min(32 + COLUMNS * CELL_WIDTH),
        height: height - PANEL_HEIGHT - 64,
    };
    let terminal = unsafe { &mut *(&raw mut TERMINAL) };
    desktop.draw_frame();
    desktop.draw_text(terminal);
    desktop.draw_clock();
    say!("desktop ready, {}x{}", width, height);
    timer(INBOX, 100);

    let mut chunk = [0u8; 1024];
    while let Some(word) = receive(INBOX) {
        if word >= note::BASE {
            if word & note::LOG != 0 {
                loop {
                    let count = log_read(SCREEN, &mut chunk);
                    terminal.feed(&chunk[..count], desktop.columns());
                    if count < chunk.len() {
                        break;
                    }
                }
                desktop.draw_text(terminal);
            }
            if word & note::TIMER != 0 {
                desktop.draw_clock();
                timer(INBOX, 100);
            }
            continue;
        }
        // Остальное — символы, которые набирает пользователь.
        match word as u8 {
            b'\n' => terminal.input_length = 0,
            8 => terminal.input_length = terminal.input_length.saturating_sub(1),
            symbol if terminal.input_length < COLUMNS => {
                terminal.input[terminal.input_length] = symbol;
                terminal.input_length += 1;
            }
            _ => {}
        }
        desktop.draw_input(terminal);
    }
    0
}
