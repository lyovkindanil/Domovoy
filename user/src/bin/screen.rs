//! screen — служба экрана и окон.
//!
//! Забирает экран у ядра и собирает на нём рабочий стол: фон, панель задач и
//! окна. Каждое окно — поверхность в памяти: окно терминала служба рисует
//! сама (в нём журнал системы и строка, которую набирает пользователь),
//! остальные программы просят окна у службы и рисуют в общей памяти. Служба
//! складывает окна в нужном порядке, двигает и закрывает их мышью, рисует
//! указатель и передаёт нажатия клавиш программе активного окна.
#![no_std]
#![no_main]

use domovoy_user::draw::{corner, Rect, Surface};
use domovoy_user::draw::mix;
use domovoy_user::text::{HEADING, MONO, UI, UI_BOLD};
use domovoy_user::*;

const SCREEN: u64 = 0;
const INBOX: u64 = 1;
/// Канал оболочки: туда уходит набранное в окне терминала.
const KEYS: u64 = 2;
/// Право выключить компьютер.
const POWER: u64 = 3;

// Цвета из прототипа оболочки: тёмная тема с янтарным акцентом.
const DESKTOP: u32 = 0x0F1218;
const PANEL: u32 = 0x1C212B;
const WINDOW: u32 = 0x171B24;
const TITLE: u32 = 0x1A1F29;
const PILL: u32 = 0x232A37;
const TILE: u32 = 0x2A3241;
const EDGE: u32 = 0x343D4D;
const BORDER: u32 = 0x2C3442;
const SHADOW: u32 = 0x000000;
const TEXT: u32 = 0xECEEF2;
const MUTED: u32 = 0xA3ABB8;
const ICON: u32 = 0xB4BCC9;
const ACCENT: u32 = 0xF2A65A;
const INK: u32 = 0x1A1206;
const GOOD: u32 = 0x6CCB8B;

/// Клетка терминала: шрифт с символами одной ширины.
const CELL_WIDTH: i32 = 9;
const CELL_HEIGHT: i32 = 19;
/// Полоса внизу экрана, занятая панелью задач вместе с отступами.
const PANEL_HEIGHT: i32 = 84;
const TITLE_HEIGHT: i32 = 48;
/// Радиус скругления углов окна.
const RADIUS: i32 = 16;
const COLUMNS: usize = 128;
const ROWS: usize = 64;
const WINDOWS: usize = 8;
const TERMINAL: usize = 0;
/// Кнопки окон на панели задач: где начинаются и какой у них шаг.
const TASKS_LEFT: i32 = 86;
const TASK_STEP: i32 = 140;
/// Размер кнопок панели задач и радиус их углов.
const BUTTON: i32 = 46;
const BUTTON_RADIUS: i32 = 13;

/// Программы в меню «Пуск»: название, откуда она, и её имя на диске (у
/// встроенного терминала его нет).
const APPS: [(&str, &str, Option<u64>); 2] = [("Terminal", "Built in", None), ("About", "On disk", Some(0))];
const MENU_WIDTH: i32 = 520;
const MENU_HEIGHT: i32 = 249;
const MENU_CELL: i32 = 114;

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
        let rows = ((height - 12 - INPUT_HEIGHT) / CELL_HEIGHT) as usize;
        surface.fill(0, 0, width, height - INPUT_HEIGHT, WINDOW);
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
            MONO.draw_bytes(surface, 16, 10 + row as i32 * CELL_HEIGHT, color, text);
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
        let end = MONO.draw_bytes(surface, start, y + 11, TEXT, shown);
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

/// Обои из прототипа: тёмный фон и круги, расходящиеся от янтарного солнца.
fn draw_wallpaper(surface: &Surface) {
    let (width, height) = (surface.width as i64, surface.height as i64);
    let (center_x, center_y) = (width * 1040 / 1440, height * 330 / 900);
    let rings = [(520, 0x141924), (360, 0x19202D), (210, 0x1F2837), (84, mix(0x1F2837, ACCENT, 230))];
    for y in 0..height {
        for x in 0..width {
            let distance = (x - center_x) * (x - center_x) + (y - center_y) * (y - center_y);
            let mut color = DESKTOP;
            for (radius, ring) in rings {
                let radius = radius * width / 1440;
                // Насколько точка внутри круга: у края цвет смешивается, чтобы край был гладким.
                let alpha = (128 - (distance - radius * radius) * 255 / (2 * radius)).clamp(0, 255) as u32;
                match alpha {
                    0 => break,
                    255 => color = ring,
                    _ => color = mix(color, ring, alpha),
                }
            }
            unsafe { surface.pixels.add((y * width + x) as usize).write(color) };
        }
    }
}

/// День месяца и номер месяца (с нуля) по числу дней с начала 2000 года.
fn date(mut days: u64) -> (u64, usize) {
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
    (days + 1, month)
}

/// Целая часть квадратного корня.
fn root(number: i32) -> i32 {
    let mut guess = number.max(1);
    let mut next = (guess + 1) / 2;
    while next < guess {
        guess = next;
        next = (guess + number / guess) / 2;
    }
    if number <= 0 { 0 } else { guess }
}

/// Завести поверхность в новой памяти.
fn surface_create(width: usize, height: usize) -> Option<Surface> {
    let memory = memory_create(((width * height * 4 + 4095) / 4096) as u64)?;
    Some(Surface::new(memory_map(memory)? as *mut u32, width, height))
}

/// Тень окна: на сколько точек она выходит за окно и насколько смещена вниз.
const SHADOW_REACH: i32 = 32;
const SHADOW_DROP: i32 = 12;

struct Window {
    title: [u8; screen::TITLE_LENGTH],
    title_length: usize,
    /// Левый верхний угол окна вместе с заголовком.
    x: i32,
    y: i32,
    /// Содержимое окна под заголовком. Пока программа не отдала память
    /// окна, его нет и окно не показывается.
    surface: Option<Surface>,
    /// Право писать в канал программы и право на память окна: от обоих
    /// служба отказывается, когда окно закрыто. У терминала их нет.
    events: u64,
    memory: u64,
    /// Метка права, выданного программе этого окна.
    badge: u64,
}

impl Window {
    fn title(&self) -> &[u8] {
        &self.title[..self.title_length]
    }

    fn name(&self) -> &str {
        core::str::from_utf8(self.title()).unwrap_or("?")
    }

    fn size(&self) -> (i32, i32) {
        self.surface.as_ref().map_or((0, 0), |surface| (surface.width as i32, surface.height as i32))
    }

    /// Место окна на экране вместе с рамкой и тенью.
    fn outline(&self) -> Rect {
        let (width, height) = self.size();
        let reach = SHADOW_REACH;
        Rect::new(self.x - reach, self.y - reach, width + 2 * reach, TITLE_HEIGHT + height + 2 * reach + SHADOW_DROP)
    }

    /// Само окно: заголовок и содержимое.
    fn frame(&self) -> Rect {
        let (width, height) = self.size();
        Rect::new(self.x, self.y, width, TITLE_HEIGHT + height)
    }
}

struct Desktop {
    screen: ScreenMemory,
    /// Здесь рабочий стол собирается, прежде чем попасть на экран: так на
    /// экране не видно, как окна рисуются одно поверх другого.
    back: Surface,
    /// Обои: рисуются один раз при запуске.
    wallpaper: Surface,
    /// Открыто ли меню «Пуск».
    menu_open: bool,
    /// Кнопка выключения нажата один раз и ждёт подтверждения.
    power_armed: bool,
    /// Разница между временем по часам компьютера (секунды с 2000 года) и
    /// временем работы системы; пока драйвер часов молчит, её нет.
    clock_offset: Option<u64>,
    windows: [Option<Window>; WINDOWS],
    /// Показанные окна от нижнего к верхнему. Верхнее окно — активное.
    order: [usize; WINDOWS],
    shown: usize,
    pointer: (i32, i32),
    buttons: u64,
    /// Окно, которое сейчас тащат мышью, и место, за которое его держат.
    dragged: Option<(usize, i32, i32)>,
    /// Сколько окон открыто за всё время: из этого числа получается метка
    /// права очередного окна, и метки не повторяются.
    opened: u64,
}

impl Desktop {
    fn width(&self) -> i32 {
        self.screen.width as i32
    }

    fn height(&self) -> i32 {
        self.screen.height as i32
    }

    fn active(&self) -> usize {
        self.order[self.shown - 1]
    }

    fn window(&self, index: usize) -> &Window {
        self.windows[index].as_ref().unwrap_or_else(|| exit(2))
    }

    fn is_shown(&self, index: usize) -> bool {
        self.order[..self.shown].contains(&index)
    }

    /// Панель задач: плавает над нижним краем экрана.
    fn panel(&self) -> Rect {
        Rect::new(12, self.height() - 72, self.width() - 24, 60)
    }

    fn menu(&self) -> Rect {
        Rect::new(12, self.height() - PANEL_HEIGHT - MENU_HEIGHT, MENU_WIDTH, MENU_HEIGHT)
    }

    /// Место программы в меню «Пуск».
    fn menu_cell(&self, index: usize) -> Rect {
        let menu = self.menu();
        Rect::new(menu.x + 20 + index as i32 * (MENU_CELL + 8), menu.y + 50, MENU_CELL, 112)
    }

    /// Кнопка выключения в меню «Пуск».
    fn power_button(&self) -> Rect {
        let menu = self.menu();
        Rect::new(menu.x + menu.width - 64, menu.y + 189, 44, 44)
    }

    fn toggle_menu(&mut self) {
        self.menu_open = !self.menu_open;
        self.power_armed = false;
        let menu = self.menu();
        self.compose(Rect::new(menu.x - 40, menu.y - 40, menu.width + 80, menu.height + 80).union(self.panel()));
    }

    /// Собрать заново участок рабочего стола и показать его на экране.
    fn compose(&mut self, area: Rect) {
        self.back.set_clip(area);
        let area = self.back.clip;
        if area.is_empty() {
            return;
        }
        self.back.blit(0, 0, &self.wallpaper);

        for &index in &self.order[..self.shown] {
            let window = self.window(index);
            let Some(surface) = &window.surface else { continue };
            let active = index == self.active();
            let frame = window.frame();
            self.shadow(frame, if active { 150 } else { 90 });
            self.back.round_fill(frame.x - 1, frame.y - 1, frame.width + 2, frame.height + 2, RADIUS + 1, corner::ALL, if active { EDGE } else { BORDER });
            self.back.round_fill(frame.x, frame.y, frame.width, TITLE_HEIGHT, RADIUS, corner::TOP, TITLE);
            self.back.fill(frame.x, frame.y + TITLE_HEIGHT - 1, frame.width, 1, BORDER);
            UI_BOLD.draw_bytes(&self.back, frame.x + 18, frame.y + 15, if active { TEXT } else { MUTED }, window.title());
            // Кнопки окна, как в Windows: свернуть, развернуть, закрыть.
            let (right, middle) = (frame.x + frame.width, frame.y + TITLE_HEIGHT / 2);
            self.back.blend_fill(right - 124, middle, 12, 1, ICON, 255);
            self.back.blend_fill(right - 124, middle + 1, 12, 1, ICON, 90);
            self.back.round_fill(right - 80, middle - 6, 12, 12, 3, corner::ALL, ICON);
            self.back.round_fill(right - 79, middle - 5, 10, 10, 2, corner::ALL, TITLE);
            for step in 0..11 {
                for (x, y) in [(right - 35 + step, middle - 5 + step), (right - 25 - step, middle - 5 + step)] {
                    self.back.blend(x, y, ICON, 255);
                    self.back.blend(x + 1, y, ICON, 90);
                    self.back.blend(x - 1, y, ICON, 90);
                }
            }
            self.back.blit_rounded(frame.x, frame.y + TITLE_HEIGHT, surface, RADIUS, corner::BOTTOM);
        }

        if self.menu_open {
            self.draw_menu();
        }
        self.draw_panel();
        self.present(area);
    }

    /// Мягкая тень вокруг прямоугольника: чем дальше от него, тем слабее.
    /// `strength` — плотность тени у самого края (0–255).
    fn shadow(&self, frame: Rect, strength: i32) {
        let reach = SHADOW_REACH;
        let around = Rect::new(frame.x - reach, frame.y - reach + SHADOW_DROP, frame.width + 2 * reach, frame.height + 2 * reach)
            .intersect(self.back.clip);
        // Тень отбрасывает прямоугольник чуть меньше окна, сдвинутый вниз.
        let (left, right) = (frame.x + RADIUS, frame.x + frame.width - RADIUS);
        let (top, bottom) = (frame.y + RADIUS + SHADOW_DROP, frame.y + frame.height - RADIUS + SHADOW_DROP);
        let range = reach + RADIUS;
        for y in around.y..around.y + around.height.max(0) {
            let away_y = (top - y).max(y - bottom).max(0);
            for x in around.x..around.x + around.width.max(0) {
                if frame.contains(x, y) {
                    continue;
                }
                let away_x = (left - x).max(x - right).max(0);
                let distance = root(away_x * away_x + away_y * away_y);
                if distance < range {
                    let fade = range - distance;
                    self.back.blend(x, y, SHADOW, (strength * fade * fade / (range * range)) as u32);
                }
            }
        }
    }

    /// Панель задач поверх окон: кнопка «Пуск», открытые окна, часы.
    fn draw_panel(&self) {
        let bar = self.panel();
        self.back.round_fill(bar.x - 1, bar.y - 1, bar.width + 2, bar.height + 2, 19, corner::ALL, EDGE);
        self.back.round_fill(bar.x, bar.y, bar.width, bar.height, 18, corner::ALL, PANEL);
        let top = bar.y + 7;
        self.back.round_fill(bar.x + 7, top, BUTTON, BUTTON, BUTTON_RADIUS, corner::ALL, ACCENT);
        HEADING.draw(&self.back, bar.x + 7 + (BUTTON - HEADING.width("D")) / 2, top + 5, INK, "D");
        self.back.fill(bar.x + 63, bar.y + 16, 1, 28, EDGE);
        let mut left = TASKS_LEFT;
        for index in (0..WINDOWS).filter(|&index| self.is_shown(index)) {
            let active = index == self.active();
            if active {
                self.back.round_fill(left, top, TASK_STEP - 8, BUTTON, BUTTON_RADIUS, corner::ALL, PILL);
            }
            let title = self.window(index).title();
            UI.draw_bytes(&self.back, left + 14, top + 12, if active { TEXT } else { MUTED }, &title[..title.len().min(12)]);
            self.back.round_fill(left + (TASK_STEP - 8) / 2 - 6, top + 39, 12, 3, 1, corner::ALL, if active { ACCENT } else { EDGE });
            left += TASK_STEP;
        }
        // Часы: время и дата, а пока драйвер часов молчит — время работы.
        let (mut first, mut second) = (Line::new(), Line::new());
        let seconds = time() / 100;
        match self.clock_offset {
            Some(offset) => {
                const MONTHS: [&str; 12] =
                    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                let now = offset + seconds;
                let (day, month) = date(now / 86400);
                let _ = core::fmt::write(&mut first, format_args!("{:02}:{:02}", now / 3600 % 24, now / 60 % 60));
                let _ = core::fmt::write(&mut second, format_args!("{} {}", day, MONTHS[month]));
            }
            None => {
                let _ = core::fmt::write(&mut first, format_args!("{:02}:{:02}", seconds / 3600, seconds / 60 % 60));
                let _ = core::fmt::write(&mut second, format_args!("uptime"));
            }
        }
        let width = UI_BOLD.width(first.as_str()).max(UI.width(second.as_str())) + 28;
        let right = bar.x + bar.width - 7;
        self.back.round_fill(right - width, top, width, BUTTON, BUTTON_RADIUS, corner::ALL, PILL);
        UI_BOLD.draw(&self.back, right - 14 - UI_BOLD.width(first.as_str()), top + 5, TEXT, first.as_str());
        UI.draw(&self.back, right - 14 - UI.width(second.as_str()), top + 23, MUTED, second.as_str());
    }

    /// Меню «Пуск»: закреплённые программы и пользователь.
    fn draw_menu(&self) {
        let menu = self.menu();
        self.shadow(menu, 150);
        self.back.round_fill(menu.x - 1, menu.y - 1, menu.width + 2, menu.height + 2, 21, corner::ALL, EDGE);
        self.back.round_fill(menu.x, menu.y, menu.width, menu.height, 20, corner::ALL, PANEL);
        UI.draw(&self.back, menu.x + 20, menu.y + 20, MUTED, "Pinned");
        for (index, (name, origin, _)) in APPS.iter().enumerate() {
            let cell = self.menu_cell(index);
            let tile = cell.x + (cell.width - 48) / 2;
            self.back.round_fill(tile, cell.y + 12, 48, 48, 14, corner::ALL, TILE);
            let letter = &name[..1];
            HEADING.draw(&self.back, tile + (48 - HEADING.width(letter)) / 2, cell.y + 18, TEXT, letter);
            UI.draw(&self.back, cell.x + (cell.width - UI.width(name)) / 2, cell.y + 66, TEXT, name);
            UI.draw(&self.back, cell.x + (cell.width - UI.width(origin)) / 2, cell.y + 86, MUTED, origin);
        }
        let line = menu.y + 178;
        self.back.fill(menu.x + 20, line, menu.width - 40, 1, EDGE);
        self.back.round_fill(menu.x + 20, line + 15, 36, 36, 18, corner::ALL, ACCENT);
        UI_BOLD.draw(&self.back, menu.x + 68, line + 24, TEXT, "User");
        // Кнопка выключения: первый щелчок спрашивает, второй выключает.
        let button = self.power_button();
        let (ground, ink) = if self.power_armed { (ACCENT, INK) } else { (TILE, TEXT) };
        self.back.round_fill(button.x, button.y, button.width, button.height, 12, corner::ALL, ground);
        let (x, y) = (button.x + 13, button.y + 14);
        self.back.round_fill(x, y, 18, 18, 9, corner::ALL, ink);
        self.back.round_fill(x + 2, y + 2, 14, 14, 7, corner::ALL, ground);
        self.back.fill(x + 5, y - 1, 8, 7, ground);
        self.back.fill(x + 8, y - 3, 2, 10, ink);
        if self.power_armed {
            let question = "Click again to power off";
            UI.draw(&self.back, button.x - 12 - UI.width(question), line + 24, TEXT, question);
        }
    }

    /// Показать на экране содержимое окна или его части (место задано
    /// относительно содержимого окна).
    fn compose_window(&mut self, index: usize, part: Rect) {
        let window = self.window(index);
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
        let place = self.order[..self.shown].iter().position(|&window| window == index).unwrap_or(0);
        self.order.copy_within(place + 1..self.shown, place);
        self.order[self.shown - 1] = index;
        // Меняются рамки окон и панель задач.
        self.compose(self.back.bounds());
        say!("active window: {}", self.window(index).name());
    }

    /// Программа просит окно: запоминаем её канал и выдаём право окна. У
    /// права своя метка, по ней служба узнаёт сообщения именно этой программы.
    fn open(&mut self, events: u64) {
        let badge = screen::BADGE_WINDOWS + self.opened;
        let link = derive_badged(INBOX, rights::SEND, badge);
        let free = self.windows.iter().position(|window| window.is_none());
        match (free, link) {
            (Some(index), Some(link)) if post_right(events, screen::event::OPENED, link) => {
                self.opened += 1;
                self.windows[index] = Some(Window {
                    title: [0; screen::TITLE_LENGTH],
                    title_length: 0,
                    x: 0,
                    y: 0,
                    surface: None,
                    events,
                    memory: NONE,
                    badge,
                });
            }
            _ => {
                post(events, screen::event::REFUSED);
                drop_right(events);
            }
        }
        if let Some(link) = link {
            drop_right(link);
        }
    }

    /// Окно, программе которого выдано право с такой меткой.
    fn owned(&self, badge: u64) -> Option<usize> {
        self.windows.iter().position(|window| window.as_ref().is_some_and(|window| window.badge == badge))
    }

    /// Программа отдала память окна: проверяем её и показываем окно.
    fn attach(&mut self, index: usize, width: usize, height: usize, memory: u64) {
        let waiting = matches!(self.windows.get(index), Some(Some(window)) if window.surface.is_none());
        let bytes = width * height * 4;
        // Памяти должно хватать на заявленный размер: иначе служба вышла бы
        // за её пределы.
        let fits = (64..=self.screen.width).contains(&width)
            && (32..=self.screen.height).contains(&height)
            && memory_size(memory).is_some_and(|pages| pages as usize * 4096 >= bytes + screen::TITLE_LENGTH);
        let pixels = if waiting && fits { memory_map(memory) } else { None };
        let Some(pixels) = pixels else {
            drop_right(memory);
            return;
        };
        let opened = (self.shown - 1) as i32;
        let (x, y) = (self.width() - width as i32 - 72 - 32 * opened, 96 + 32 * opened);
        let Some(window) = self.windows[index].as_mut() else { return };
        let title = unsafe { core::slice::from_raw_parts(pixels.add(bytes), screen::TITLE_LENGTH) };
        window.title_length = title.iter().position(|&byte| !byte.is_ascii_graphic() && byte != b' ').unwrap_or(title.len());
        window.title[..window.title_length].copy_from_slice(&title[..window.title_length]);
        window.surface = Some(Surface::new(pixels as *mut u32, width, height));
        window.memory = memory;
        (window.x, window.y) = (x.max(0), y);
        self.order[self.shown] = index;
        self.shown += 1;
        self.compose(self.back.bounds());
        say!("window {} opened, {}x{}", self.window(index).name(), width, height);
    }

    /// Убрать окно: его закрыл пользователь или его программы больше нет.
    fn remove(&mut self, index: usize, reason: &str) {
        let Some(window) = self.windows[index].take() else { return };
        post(window.events, screen::event::CLOSED);
        drop_right(window.events);
        drop_right(window.memory);
        if let Some(place) = self.order[..self.shown].iter().position(|&shown| shown == index) {
            self.order.copy_within(place + 1..self.shown, place);
            self.shown -= 1;
            self.dragged = None;
            self.compose(self.back.bounds());
        }
        say!("window {} {}", window.name(), reason);
    }

    /// Убрать окна программ, которые завершились, не закрыв их: канал такой
    /// программы закрыт, и право писать в него больше не действует.
    fn sweep(&mut self) {
        for index in 0..WINDOWS {
            let orphaned = matches!(&self.windows[index], Some(window) if window.events != NONE && !right_alive(window.events));
            if orphaned {
                self.remove(index, "removed, its program is gone");
            }
        }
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
                let window = self.window(index);
                say!("window {} placed at {}, {}", window.name(), window.x, window.y);
            }
        }
        if pressed {
            self.on_press(x, y);
        } else if let Some((index, hold_x, hold_y)) = self.dragged {
            // Окно едет за указателем, но заголовок остаётся в пределах экрана.
            let (width, limit) = (self.window(index).size().0, self.height() - PANEL_HEIGHT - TITLE_HEIGHT);
            let old = self.window(index).outline();
            let (new_x, new_y) = ((x - hold_x).clamp(64 - width, self.width() - 64), (y - hold_y).clamp(0, limit));
            if let Some(window) = self.windows[index].as_mut() {
                (window.x, window.y) = (new_x, new_y);
            }
            let new = self.window(index).outline();
            if old != new {
                self.compose(old.union(new));
            }
        }
        // Стираем указатель на прежнем месте и рисуем на новом.
        self.present(before);
        self.draw_pointer();
    }

    /// Нажата левая кнопка мыши.
    fn on_press(&mut self, x: i32, y: i32) {
        let bar = self.panel();
        let on_start = Rect::new(bar.x + 7, bar.y + 7, BUTTON, BUTTON).contains(x, y);
        if self.menu_open && self.power_button().contains(x, y) {
            if self.power_armed {
                say!("powering off");
                power_off(POWER);
                say!("this computer cannot be powered off by the system");
            }
            self.power_armed = true;
            self.compose(self.menu());
            return;
        }
        if self.menu_open {
            // Любой щелчок закрывает меню; щелчок по программе её запускает.
            let chosen = (0..APPS.len()).find(|&index| self.menu_cell(index).contains(x, y));
            let inside = self.menu().contains(x, y);
            self.toggle_menu();
            match chosen.map(|index| APPS[index]) {
                Some((name, _, Some(program))) => {
                    say!("start menu: opening {}", name);
                    post(KEYS, screen::LAUNCH | program);
                }
                Some((_, _, None)) => self.raise(TERMINAL),
                None => {}
            }
            if inside || on_start {
                return;
            }
        } else if on_start {
            self.toggle_menu();
            say!("start menu opened");
            return;
        }
        if bar.contains(x, y) {
            // Кнопки окон на панели задач идут в порядке номеров окон.
            let task = (x - TASKS_LEFT) / TASK_STEP;
            let shown = (0..WINDOWS).filter(|&index| self.is_shown(index)).nth(task.max(0) as usize);
            if let (true, Some(index)) = (x >= TASKS_LEFT, shown) {
                self.raise(index);
            }
            return;
        }
        let hit = self.order[..self.shown].iter().rev().find(|&&index| self.window(index).frame().contains(x, y));
        let Some(&index) = hit else { return };
        self.raise(index);
        let window = self.window(index);
        let frame = window.frame();
        if y >= frame.y + TITLE_HEIGHT {
            // Щелчок внутри окна достаётся его программе.
            if index != TERMINAL {
                post(window.events, screen::event::CLICK | ((y - frame.y - TITLE_HEIGHT) as u64) << 16 | (x - frame.x) as u64);
            }
        } else if x >= frame.x + frame.width - 52 {
            // Кнопка закрытия. Терминал — часть самой службы, он не закрывается.
            if index != TERMINAL {
                self.remove(index, "closed");
            }
        } else {
            self.dragged = Some((index, x - frame.x, y - frame.y));
        }
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(screen) = screen_take(SCREEN) else { return 1 };
    if screen.width < 640 || screen.height < 480 || !log_bind(SCREEN, INBOX) {
        return 1;
    }
    let (width, height) = (screen.width, screen.height);
    let terminal_width = (width - 80).min(34 + COLUMNS * CELL_WIDTH as usize);
    let terminal_height = height - PANEL_HEIGHT as usize - 44 - TITLE_HEIGHT as usize;
    let surfaces =
        (surface_create(width, height), surface_create(width, height), surface_create(terminal_width, terminal_height));
    let (Some(back), Some(wallpaper), Some(terminal)) = surfaces else { return 1 };
    draw_wallpaper(&wallpaper);
    let mut title = [0; screen::TITLE_LENGTH];
    title[..8].copy_from_slice(b"Terminal");
    let mut desktop = Desktop {
        screen,
        back,
        wallpaper,
        menu_open: false,
        power_armed: false,
        clock_offset: None,
        windows: [const { None }; WINDOWS],
        order: [TERMINAL; WINDOWS],
        shown: 1,
        pointer: (width as i32 / 2, height as i32 / 2),
        buttons: 0,
        dragged: None,
        opened: 0,
    };
    desktop.windows[TERMINAL] =
        Some(Window { title, title_length: 8, x: 40, y: 28, surface: Some(terminal), events: NONE, memory: NONE, badge: 0 });
    // Поверхность терминала живёт всё время работы службы.
    let terminal = {
        let surface = desktop.window(TERMINAL).surface.as_ref().unwrap_or_else(|| exit(2));
        Surface::new(surface.pixels, surface.width, surface.height)
    };
    let content = unsafe { &mut *(&raw mut CONTENT) };
    content.draw(&terminal);
    desktop.compose(desktop.back.bounds());
    say!("desktop ready, {}x{}", width, height);
    timer(INBOX, 100);

    let mut chunk = [0u8; 1024];
    while let Some(message) = receive_message(INBOX) {
        let word = message.word;
        if word >= note::BASE {
            if word & note::LOG != 0 {
                loop {
                    let count = log_read(SCREEN, &mut chunk);
                    content.feed(&chunk[..count], columns(&terminal));
                    if count < chunk.len() {
                        break;
                    }
                }
                content.draw(&terminal);
                desktop.compose(desktop.window(TERMINAL).frame());
            }
            if word & note::TIMER != 0 {
                desktop.sweep();
                // Часы на панели задач.
                let panel = desktop.panel();
                desktop.compose(Rect::new(panel.x + panel.width - 200, panel.y, 200, panel.height));
                timer(INBOX, 100);
            }
            continue;
        }

        if message.badge == screen::BADGE_CLOCK {
            // Драйвер часов сообщил время: показываем его на панели задач.
            if word & screen::TIME != 0 {
                desktop.clock_offset = Some((word & 0xFFFF_FFFF).saturating_sub(time() / 100));
                desktop.compose(desktop.panel());
            }
            if let Some(right) = message.right {
                drop_right(right);
            }
            continue;
        }
        if message.badge != screen::BADGE_INPUT {
            // Сообщения программ. По общему праву можно только попросить
            // окно; память окна и перерисовка принимаются по праву этого окна.
            let owned = desktop.owned(message.badge).filter(|_| message.badge >= screen::BADGE_WINDOWS);
            match (message.right, owned) {
                (Some(right), _) if word & screen::OPEN != 0 => desktop.open(right),
                (Some(right), Some(index)) if word & screen::SURFACE != 0 => {
                    desktop.attach(index, (word & 0xFFFF) as usize, (word >> 16 & 0xFFFF) as usize, right)
                }
                (Some(right), _) => {
                    drop_right(right);
                }
                (None, Some(index)) if word & screen::DAMAGE != 0 && desktop.is_shown(index) => {
                    desktop.compose(desktop.window(index).frame())
                }
                _ => {}
            }
            continue;
        }
        // Дальше — только драйвер клавиатуры и мыши.
        if let Some(right) = message.right {
            drop_right(right);
        }
        if word & screen::POINTER != 0 {
            desktop.on_pointer(word as u16 as i16 as i32, (word >> 16) as u16 as i16 as i32, word >> 32 & 7);
            continue;
        }
        // Набранный символ достаётся активному окну.
        let active = desktop.active();
        if active != TERMINAL {
            post(desktop.window(active).events, screen::event::KEY | word & 0xFF);
            continue;
        }
        post(KEYS, word & 0xFF);
        match word as u8 {
            b'\n' => content.input_length = 0,
            8 => content.input_length = content.input_length.saturating_sub(1),
            symbol if content.input_length < COLUMNS => {
                content.input[content.input_length] = symbol;
                content.input_length += 1;
            }
            _ => {}
        }
        let changed = content.draw_input(&terminal);
        desktop.compose_window(TERMINAL, changed);
    }
    0
}
