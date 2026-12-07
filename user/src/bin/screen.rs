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
use domovoy_user::text::{MONO, UI, UI_BOLD};
use domovoy_user::*;

const SCREEN: u64 = 0;
const INBOX: u64 = 1;
/// Канал оболочки: туда уходит набранное в окне терминала.
const KEYS: u64 = 2;

// Цвета из прототипа оболочки: тёмная тема с янтарным акцентом.
const DESKTOP_TOP: u32 = 0x161B26;
const DESKTOP_BOTTOM: u32 = 0x0B0E14;
const PANEL: u32 = 0x1B212C;
const WINDOW: u32 = 0x0D1017;
const TITLE: u32 = 0x232A37;
const TITLE_ACTIVE: u32 = 0x2A3242;
const EDGE: u32 = 0x465064;
const BORDER: u32 = 0x343D4D;
const SHADOW: u32 = 0x07090D;
const TEXT: u32 = 0xE6E8EC;
const MUTED: u32 = 0x8A93A3;
const ACCENT: u32 = 0xF2A65A;
const GOOD: u32 = 0x6CCB8B;

/// Клетка терминала: шрифт с символами одной ширины.
const CELL_WIDTH: i32 = 9;
const CELL_HEIGHT: i32 = 19;
const PANEL_HEIGHT: i32 = 52;
const TITLE_HEIGHT: i32 = 38;
/// Радиус скругления углов окна.
const RADIUS: i32 = 10;
const COLUMNS: usize = 128;
const ROWS: usize = 64;
const WINDOWS: usize = 8;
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

/// Завести поверхность в новой памяти.
fn surface_create(width: usize, height: usize) -> Option<Surface> {
    let memory = memory_create(((width * height * 4 + 4095) / 4096) as u64)?;
    Some(Surface::new(memory_map(memory)? as *mut u32, width, height))
}

/// Тень окна: на сколько точек она выходит за окно и насколько смещена вниз.
const SHADOW_REACH: i32 = 18;
const SHADOW_DROP: i32 = 6;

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

        for &index in &self.order[..self.shown] {
            let window = self.window(index);
            let Some(surface) = &window.surface else { continue };
            let active = index == self.active();
            let frame = window.frame();
            // Мягкая тень: несколько полупрозрачных рамок, каждая шире предыдущей.
            for layer in 1..=6 {
                let reach = layer * SHADOW_REACH / 6;
                let (left, right) = (frame.x - reach, frame.x + frame.width);
                let (top, bottom) = (frame.y - reach + SHADOW_DROP, frame.y + frame.height);
                let alpha = if active { 16 } else { 9 };
                self.back.blend_fill(left, top, frame.width + 2 * reach, frame.y - top, SHADOW, alpha);
                self.back.blend_fill(left, bottom, frame.width + 2 * reach, reach + SHADOW_DROP, SHADOW, alpha);
                self.back.blend_fill(left, frame.y.max(top), reach, bottom - frame.y.max(top), SHADOW, alpha);
                self.back.blend_fill(right, frame.y.max(top), reach, bottom - frame.y.max(top), SHADOW, alpha);
            }
            let edge = if active { EDGE } else { BORDER };
            self.back.round_fill(frame.x - 1, frame.y - 1, frame.width + 2, frame.height + 2, RADIUS + 1, corner::ALL, edge);
            let title = if active { TITLE_ACTIVE } else { TITLE };
            self.back.round_fill(frame.x, frame.y, frame.width, TITLE_HEIGHT, RADIUS, corner::TOP, title);
            let ink = if active { TEXT } else { MUTED };
            UI_BOLD.draw_bytes(&self.back, frame.x + 16, frame.y + 10, ink, window.title());
            // Кнопки окна, как в Windows: свернуть, развернуть, закрыть.
            let (right, middle) = (frame.x + frame.width, frame.y + TITLE_HEIGHT / 2);
            self.back.fill(right - 99, middle, 10, 1, MUTED);
            self.back.fill(right - 63, middle - 5, 10, 10, MUTED);
            self.back.fill(right - 62, middle - 4, 8, 8, title);
            for step in 0..10 {
                for (x, y) in [(right - 27 + step, middle - 5 + step), (right - 18 - step, middle - 5 + step)] {
                    self.back.blend(x, y, ink, 255);
                    self.back.blend(x + 1, y, ink, 90);
                    self.back.blend(x - 1, y, ink, 90);
                }
            }
            self.back.blit_rounded(frame.x, frame.y + TITLE_HEIGHT, surface, RADIUS, corner::BOTTOM);
        }

        // Панель задач внизу, поверх окон: кнопка системы, открытые окна, часы.
        let panel = height - PANEL_HEIGHT;
        self.back.fill(0, panel, width, PANEL_HEIGHT, PANEL);
        self.back.fill(0, panel, width, 1, BORDER);
        self.back.round_fill(16, panel + 9, 128, 34, 9, corner::ALL, ACCENT);
        let label = "Domovoy";
        UI_BOLD.draw(&self.back, 16 + (128 - UI_BOLD.width(label)) / 2, panel + 17, 0x1A1206, label);
        let mut left = TASKS_LEFT;
        for index in (0..WINDOWS).filter(|&index| self.is_shown(index)) {
            let active = index == self.active();
            if active {
                self.back.round_fill(left, panel + 9, TASK_STEP - 12, 34, 9, corner::ALL, TITLE_ACTIVE);
                self.back.round_fill(left + (TASK_STEP - 12) / 2 - 12, panel + 46, 24, 3, 1, corner::ALL, ACCENT);
            }
            let title = self.window(index).title();
            UI.draw_bytes(&self.back, left + 16, panel + 17, if active { TEXT } else { MUTED }, &title[..title.len().min(12)]);
            left += TASK_STEP;
        }
        let seconds = time() / 100;
        let mut clock = Line::new();
        let _ = core::fmt::write(
            &mut clock,
            format_args!("up {:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60),
        );
        UI.draw(&self.back, width - 16 - UI.width(clock.as_str()), panel + 17, MUTED, clock.as_str());

        self.present(area);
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
        if self.panel().contains(x, y) {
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
        } else if x >= frame.x + frame.width - 40 {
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
    let terminal_height = height - PANEL_HEIGHT as usize - 64 - TITLE_HEIGHT as usize;
    let (Some(back), Some(terminal)) = (surface_create(width, height), surface_create(terminal_width, terminal_height))
    else {
        return 1;
    };
    let mut title = [0; screen::TITLE_LENGTH];
    title[..8].copy_from_slice(b"Terminal");
    let mut desktop = Desktop {
        screen,
        back,
        windows: [const { None }; WINDOWS],
        order: [TERMINAL; WINDOWS],
        shown: 1,
        pointer: (width as i32 / 2, height as i32 / 2),
        buttons: 0,
        dragged: None,
        opened: 0,
    };
    desktop.windows[TERMINAL] =
        Some(Window { title, title_length: 8, x: 40, y: 32, surface: Some(terminal), events: NONE, memory: NONE, badge: 0 });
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
                desktop.compose(Rect::new(panel.width - 180, panel.y, 180, panel.height));
                timer(INBOX, 100);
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
