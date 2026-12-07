//! screen — служба экрана и окон.
//!
//! Забирает экран у ядра и собирает на нём рабочий стол: фон, панель задач и
//! окна. Каждое окно — поверхность в памяти: окно терминала служба рисует
//! сама (в нём журнал системы и строка, которую набирает пользователь),
//! остальные рисуют их программы в общей памяти. Служба складывает окна в
//! нужном порядке, двигает их мышью и рисует указатель.
#![no_std]
#![no_main]

use domovoy_user::draw::{Rect, Surface};
use domovoy_user::font::{GLYPH_HEIGHT, GLYPH_WIDTH};
use domovoy_user::*;

const SCREEN: u64 = 0;
const INBOX: u64 = 1;
/// Общая память с окном программы `about`.
const ABOUT_SURFACE: u64 = 2;

// Цвета из прототипа оболочки: тёмная тема с янтарным акцентом.
const DESKTOP_TOP: u32 = 0x161B26;
const DESKTOP_BOTTOM: u32 = 0x0B0E14;
const PANEL: u32 = 0x1B212C;
const WINDOW: u32 = 0x0D1017;
const TITLE: u32 = 0x232A37;
const TITLE_ACTIVE: u32 = 0x2C3545;
const BORDER: u32 = 0x343D4D;
const SHADOW: u32 = 0x07090D;
const TEXT: u32 = 0xE6E8EC;
const MUTED: u32 = 0x8A93A3;
const ACCENT: u32 = 0xF2A65A;
const GOOD: u32 = 0x6CCB8B;

const SCALE: i32 = 2;
const CELL_WIDTH: i32 = (GLYPH_WIDTH as i32 + 1) * SCALE;
const CELL_HEIGHT: i32 = (GLYPH_HEIGHT as i32 + 2) * SCALE;
const PANEL_HEIGHT: i32 = 52;
const TITLE_HEIGHT: i32 = 36;
const COLUMNS: usize = 96;
const ROWS: usize = 64;
const WINDOWS: usize = 2;
const TERMINAL: usize = 0;
/// Кнопки окон на панели задач: где начинаются и какой у них шаг.
const TASKS_LEFT: i32 = 160;
const TASK_STEP: i32 = 144;

/// Указатель мыши: X — контур, точка — заливка.
const POINTER: [&[u8; 12]; 17] = [
    b"X           ",
    b"XX          ",
    b"X.X         ",
    b"X..X        ",
    b"X...X       ",
    b"X....X      ",
    b"X.....X     ",
    b"X......X    ",
    b"X.......X   ",
    b"X........X  ",
    b"X.........X ",
    b"X......XXXXX",
    b"X...X..X    ",
    b"X..XX..X    ",
    b"X.X  X..X   ",
    b"XX   X..X   ",
    b"      XX    ",
];

/// Содержимое терминала: последние строки журнала и набираемая строка.
struct Terminal {
    lines: [[u8; COLUMNS]; ROWS],
    lengths: [usize; ROWS],
    /// Номер строки, в которую сейчас идёт вывод (по кругу).
    current: usize,
    input: [u8; COLUMNS],
    input_length: usize,
}

static mut CONTENT: Terminal =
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

    /// Перерисовать журнал и строку ввода на поверхности окна.
    fn draw(&self, surface: &Surface) {
        let (width, height) = (surface.width as i32, surface.height as i32);
        let columns = columns(surface);
        let rows = ((height - 24 - CELL_HEIGHT - 12) / CELL_HEIGHT) as usize;
        surface.fill(0, 0, width, height - CELL_HEIGHT - 20, WINDOW);
        for row in 0..rows {
            let line = (self.current + ROWS - (rows - 1 - row)) % ROWS;
            let text = &self.lines[line][..self.lengths[line].min(columns)];
            let color = if text.starts_with(b"[ok]") || text.starts_with(b"domovoy: boot ok") {
                GOOD
            } else if text.starts_with(b"  [") {
                MUTED
            } else {
                TEXT
            };
            surface.text(16, 12 + row as i32 * CELL_HEIGHT, SCALE, color, text);
        }
        self.draw_input(surface);
    }

    /// Перерисовать только строку ввода. Возвращает её место на поверхности.
    fn draw_input(&self, surface: &Surface) -> Rect {
        let (width, y) = (surface.width as i32, surface.height as i32 - CELL_HEIGHT - 20);
        surface.fill(0, y, width, CELL_HEIGHT + 20, WINDOW);
        surface.fill(16, y, width - 32, 1, BORDER);
        surface.text(16, y + 12, SCALE, ACCENT, b">");
        let shown = &self.input[..self.input_length.min(columns(surface) - 3)];
        surface.text(16 + 2 * CELL_WIDTH, y + 12, SCALE, TEXT, shown);
        // Курсор.
        surface.fill(16 + (2 + shown.len() as i32) * CELL_WIDTH, y + 10, CELL_WIDTH - 2, CELL_HEIGHT - 2, ACCENT);
        Rect::new(0, y, width, CELL_HEIGHT + 20)
    }

    fn new_line(&mut self) {
        self.current = (self.current + 1) % ROWS;
        self.lengths[self.current] = 0;
    }
}

/// Сколько символов помещается в строке терминала.
fn columns(surface: &Surface) -> usize {
    ((surface.width as i32 - 32) / CELL_WIDTH).clamp(4, COLUMNS as i32) as usize
}

/// Завести поверхность в новой памяти.
fn surface_create(width: usize, height: usize) -> Option<Surface> {
    let memory = memory_create(((width * height * 4 + 4095) / 4096) as u64)?;
    Some(Surface::new(memory_map(memory)? as *mut u32, width, height))
}

struct Window {
    title: &'static [u8],
    /// Левый верхний угол окна вместе с заголовком.
    x: i32,
    y: i32,
    /// Содержимое окна под заголовком.
    surface: Surface,
}

impl Window {
    /// Место окна на экране вместе с рамкой и тенью.
    fn outline(&self) -> Rect {
        Rect::new(self.x - 1, self.y - 1, self.surface.width as i32 + 10, TITLE_HEIGHT + self.surface.height as i32 + 12)
    }

    /// Само окно: заголовок и содержимое.
    fn frame(&self) -> Rect {
        Rect::new(self.x, self.y, self.surface.width as i32, TITLE_HEIGHT + self.surface.height as i32)
    }
}

struct Desktop {
    screen: ScreenMemory,
    /// Здесь рабочий стол собирается, прежде чем попасть на экран: так на
    /// экране не видно, как окна рисуются одно поверх другого.
    back: Surface,
    windows: [Window; WINDOWS],
    /// Порядок окон от нижнего к верхнему. Верхнее окно — активное.
    order: [usize; WINDOWS],
    pointer: (i32, i32),
    buttons: u64,
    /// Окно, которое сейчас тащат мышью, и место, за которое его держат.
    dragged: Option<(usize, i32, i32)>,
}

impl Desktop {
    fn width(&self) -> i32 {
        self.screen.width as i32
    }

    fn height(&self) -> i32 {
        self.screen.height as i32
    }

    fn active(&self) -> usize {
        self.order[WINDOWS - 1]
    }

    fn panel(&self) -> Rect {
        Rect::new(0, self.height() - PANEL_HEIGHT, self.width(), PANEL_HEIGHT)
    }

    /// Собрать заново участок рабочего стола и показать его на экране.
    fn compose(&mut self, area: Rect) {
        self.back.set_clip(area);
        let area = self.back.clip;
        if area.is_empty() {
            return;
        }
        let (width, height) = (self.width(), self.height());
        // Фон плавно темнеет книзу.
        for row in area.y..area.y + area.height {
            let band = (row * 32 / height) as u32;
            let mix = |shift: u32| {
                let (from, to) = (DESKTOP_TOP >> shift & 0xFF, DESKTOP_BOTTOM >> shift & 0xFF);
                (from * (31 - band) + to * band) / 31
            };
            self.back.fill(area.x, row, area.width, 1, mix(16) << 16 | mix(8) << 8 | mix(0));
        }

        for &index in &self.order {
            let window = &self.windows[index];
            let active = index == self.active();
            let frame = window.frame();
            self.back.fill(frame.x + 8, frame.y + 10, frame.width, frame.height, SHADOW);
            self.back.fill(frame.x - 1, frame.y - 1, frame.width + 2, frame.height + 2, if active { MUTED } else { BORDER });
            self.back.fill(frame.x, frame.y, frame.width, TITLE_HEIGHT, if active { TITLE_ACTIVE } else { TITLE });
            self.back.text(frame.x + 16, frame.y + 11, 2, if active { TEXT } else { MUTED }, window.title);
            // Кнопки окна, как в Windows: свернуть, развернуть, закрыть.
            let buttons = frame.x + frame.width - 108;
            self.back.text(buttons + 8, frame.y + 11, 2, MUTED, b"_");
            self.back.fill(buttons + 44, frame.y + 12, 12, 12, MUTED);
            self.back.fill(buttons + 46, frame.y + 14, 8, 8, if active { TITLE_ACTIVE } else { TITLE });
            self.back.text(buttons + 80, frame.y + 11, 2, MUTED, b"x");
            self.back.blit(frame.x, frame.y + TITLE_HEIGHT, &window.surface);
        }

        // Панель задач внизу, поверх окон: кнопка системы, открытые окна, часы.
        let panel = height - PANEL_HEIGHT;
        self.back.fill(0, panel, width, PANEL_HEIGHT, PANEL);
        self.back.fill(0, panel, width, 1, BORDER);
        self.back.fill(16, panel + 10, 128, 32, ACCENT);
        self.back.text(32, panel + 19, 2, 0x1A1206, b"Domovoy");
        for (index, window) in self.windows.iter().enumerate() {
            let left = TASKS_LEFT + index as i32 * TASK_STEP;
            if index == self.active() {
                self.back.fill(left, panel + 10, TASK_STEP - 12, 32, TITLE);
                self.back.fill(left, panel + 46, TASK_STEP - 12, 3, ACCENT);
            }
            self.back.text(left + 16, panel + 19, 2, if index == self.active() { TEXT } else { MUTED }, window.title);
        }
        let seconds = time() / 100;
        let mut clock = Line::new();
        let _ = core::fmt::write(
            &mut clock,
            format_args!("up {:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60),
        );
        self.back.text(width - 172, panel + 19, 2, MUTED, clock.as_str().as_bytes());

        self.present(area);
    }

    /// Показать на экране содержимое окна или его части (место задано
    /// относительно содержимого окна).
    fn compose_window(&mut self, index: usize, part: Rect) {
        let window = &self.windows[index];
        let area = Rect::new(window.x + part.x, window.y + TITLE_HEIGHT + part.y, part.width, part.height)
            .intersect(window.frame());
        self.compose(area);
    }

    /// Перенести готовый участок на экран.
    fn present(&self, area: Rect) {
        let area = area.intersect(self.back.bounds());
        if area.is_empty() {
            return;
        }
        for row in area.y..area.y + area.height {
            unsafe {
                let from = self.back.pixels.add(row as usize * self.back.width + area.x as usize);
                let to = self.screen.pixels.add(row as usize * self.screen.stride + area.x as usize);
                if self.screen.bgr {
                    core::ptr::copy_nonoverlapping(from, to, area.width as usize);
                } else {
                    for column in 0..area.width as usize {
                        let color = from.add(column).read();
                        to.add(column).write((color & 0xFF) << 16 | (color & 0xFF00) | (color >> 16 & 0xFF));
                    }
                }
            }
        }
        if !area.intersect(self.pointer_place()).is_empty() {
            self.draw_pointer();
        }
    }

    fn pointer_place(&self) -> Rect {
        Rect::new(self.pointer.0, self.pointer.1, POINTER[0].len() as i32, POINTER.len() as i32)
    }

    /// Указатель рисуется прямо на экране, поверх всего.
    fn draw_pointer(&self) {
        for (row, line) in POINTER.iter().enumerate() {
            for (column, &mark) in line.iter().enumerate() {
                let (x, y) = (self.pointer.0 + column as i32, self.pointer.1 + row as i32);
                if mark == b' ' || x >= self.width() || y >= self.height() {
                    continue;
                }
                let color = if mark == b'X' { 0x000000 } else { 0xFFFFFF };
                unsafe { self.screen.pixels.add(y as usize * self.screen.stride + x as usize).write(color) };
            }
        }
    }

    /// Поднять окно наверх и сделать активным.
    fn raise(&mut self, index: usize) {
        if self.active() == index {
            return;
        }
        let place = self.order.iter().position(|&window| window == index).unwrap_or(0);
        self.order.copy_within(place + 1.., place);
        self.order[WINDOWS - 1] = index;
        // Меняются рамки обоих окон и панель задач.
        self.compose(self.back.bounds());
        say!("active window: {}", core::str::from_utf8(self.windows[index].title).unwrap_or("?"));
    }

    /// Движение мыши или нажатие её кнопок.
    fn on_pointer(&mut self, moved_x: i32, moved_y: i32, buttons: u64) {
        let before = self.pointer_place();
        self.pointer.0 = (self.pointer.0 + moved_x).clamp(0, self.width() - 1);
        self.pointer.1 = (self.pointer.1 + moved_y).clamp(0, self.height() - 1);
        let (x, y) = self.pointer;
        let pressed = buttons & 1 != 0 && self.buttons & 1 == 0;
        self.buttons = buttons;

        if buttons & 1 == 0 {
            if let Some((index, ..)) = self.dragged.take() {
                let window = &self.windows[index];
                say!("window {} placed at {}, {}", core::str::from_utf8(window.title).unwrap_or("?"), window.x, window.y);
            }
        }
        if pressed {
            if self.panel().contains(x, y) {
                let task = (x - TASKS_LEFT) / TASK_STEP;
                if x >= TASKS_LEFT && (task as usize) < WINDOWS {
                    self.raise(task as usize);
                }
            } else if let Some(&index) = self.order.iter().rev().find(|&&index| self.windows[index].frame().contains(x, y)) {
                self.raise(index);
                let window = &self.windows[index];
                if y < window.y + TITLE_HEIGHT {
                    self.dragged = Some((index, x - window.x, y - window.y));
                }
            }
        } else if let Some((index, hold_x, hold_y)) = self.dragged {
            // Окно едет за указателем, но заголовок остаётся в пределах экрана.
            let (width, limit) = (self.windows[index].surface.width as i32, self.height() - PANEL_HEIGHT - TITLE_HEIGHT);
            let old = self.windows[index].outline();
            self.windows[index].x = (x - hold_x).clamp(64 - width, self.width() - 64);
            self.windows[index].y = (y - hold_y).clamp(0, limit);
            let new = self.windows[index].outline();
            if old != new {
                self.compose(old.union(new));
            }
        }
        // Стираем указатель на прежнем месте и рисуем на новом.
        self.present(before);
        self.draw_pointer();
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(screen) = screen_take(SCREEN) else { return 1 };
    if screen.width < 640 || screen.height < 480 || !log_bind(SCREEN, INBOX) {
        return 1;
    }
    let (width, height) = (screen.width, screen.height);
    let terminal_width = (width - 80).min(32 + COLUMNS * CELL_WIDTH as usize);
    let terminal_height = height - PANEL_HEIGHT as usize - 64 - TITLE_HEIGHT as usize;
    let (Some(back), Some(terminal), Some(about)) =
        (surface_create(width, height), surface_create(terminal_width, terminal_height), memory_map(ABOUT_SURFACE))
    else {
        return 1;
    };
    let about = Surface::new(about as *mut u32, screen::ABOUT_WIDTH, screen::ABOUT_HEIGHT);
    let mut desktop = Desktop {
        screen,
        back,
        windows: [
            Window { title: b"Terminal", x: 40, y: 32, surface: terminal },
            Window { title: b"About", x: (width - screen::ABOUT_WIDTH) as i32 - 72, y: 96, surface: about },
        ],
        order: [TERMINAL, screen::ABOUT_WINDOW as usize],
        pointer: (width as i32 / 2, height as i32 / 2),
        buttons: 0,
        dragged: None,
    };
    let content = unsafe { &mut *(&raw mut CONTENT) };
    content.draw(&desktop.windows[TERMINAL].surface);
    desktop.compose(desktop.back.bounds());
    say!("desktop ready, {}x{}", width, height);
    timer(INBOX, 100);

    let mut chunk = [0u8; 1024];
    while let Some(word) = receive(INBOX) {
        if word >= note::BASE {
            if word & note::LOG != 0 {
                loop {
                    let count = log_read(SCREEN, &mut chunk);
                    content.feed(&chunk[..count], columns(&desktop.windows[TERMINAL].surface));
                    if count < chunk.len() {
                        break;
                    }
                }
                content.draw(&desktop.windows[TERMINAL].surface);
                desktop.compose(desktop.windows[TERMINAL].frame());
            }
            if word & note::TIMER != 0 {
                // Часы на панели задач.
                let panel = desktop.panel();
                desktop.compose(Rect::new(panel.width - 180, panel.y, 180, panel.height));
                timer(INBOX, 100);
            }
            continue;
        }
        if word & screen::POINTER != 0 {
            desktop.on_pointer(word as u16 as i16 as i32, (word >> 16) as u16 as i16 as i32, word >> 32 & 7);
            continue;
        }
        if word & screen::DAMAGE != 0 {
            let index = (word & 0xFF) as usize;
            if index < WINDOWS && index != TERMINAL {
                desktop.compose(desktop.windows[index].frame());
            }
            continue;
        }
        // Остальное — символы, которые набирает пользователь.
        match word as u8 {
            b'\n' => content.input_length = 0,
            8 => content.input_length = content.input_length.saturating_sub(1),
            symbol if content.input_length < COLUMNS => {
                content.input[content.input_length] = symbol;
                content.input_length += 1;
            }
            _ => {}
        }
        let changed = content.draw_input(&desktop.windows[TERMINAL].surface);
        desktop.compose_window(TERMINAL, changed);
    }
    0
}
