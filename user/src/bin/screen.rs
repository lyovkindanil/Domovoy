//! screen — служба экрана и окон.
//!
//! Забирает экран у ядра и собирает на нём рабочий стол: фон, панель задач и
//! окна. Каждое окно — поверхность в общей памяти: программы просят окна у
//! службы и рисуют в них сами. Служба складывает окна в нужном порядке,
//! двигает и закрывает их мышью, рисует указатель и передаёт нажатия клавиш
//! программе активного окна.
#![no_std]
#![no_main]

use domovoy_user::draw::{corner, Rect, Surface};
use domovoy_user::draw::mix;
use domovoy_user::icon::{Icon, LARGE, SMALL};
use domovoy_user::text::{HEADING, UI, UI_BOLD};
use domovoy_user::ui::{self, Button, Toggle};
use domovoy_user::*;

const SCREEN: u64 = 0;
const INBOX: u64 = 1;
/// Канал оболочки: ей служба передаёт просьбы запустить программу из меню «Пуск».
const KEYS: u64 = 2;
/// Право выключить компьютер.
const POWER: u64 = 3;

// Цвета из прототипа оболочки: тёмная тема с янтарным акцентом.
const DESKTOP: u32 = 0x0F1218;
const PANEL: u32 = 0x1C212B;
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

/// Полоса внизу экрана, занятая панелью задач вместе с отступами.
const PANEL_HEIGHT: i32 = 84;
const TITLE_HEIGHT: i32 = 48;
/// Радиус скругления углов окна.
const RADIUS: i32 = 16;
const WINDOWS: usize = 8;
/// Так обозначается отсутствие окна.
/// Меньше этого окно мышью не сделать.
const MIN_WIDTH: i32 = 240;
const MIN_HEIGHT: i32 = 120;
const QUICK_WIDTH: i32 = 320;
const QUICK_HEIGHT: i32 = 200;
const NO_WINDOW: usize = usize::MAX;
/// Кнопки окон на панели задач: где начинаются и какой у них шаг.
const TASKS_LEFT: i32 = 86;
const TASK_STEP: i32 = 140;
/// Размер кнопок панели задач и радиус их углов.
const BUTTON: i32 = 46;
const BUTTON_RADIUS: i32 = 13;

/// Программы в меню «Пуск»: название, откуда она, и её номер среди программ
/// на диске (терминал запущен всегда, его окно просто поднимается наверх).
const APPS: [(&str, &str, Option<u64>); 4] = [
    ("Terminal", "System", None),
    ("About", "On disk", Some(0)),
    ("Settings", "On disk", Some(1)),
    ("Domovoy AI", "On disk", Some(2)),
];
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
    /// Окно системной программы: его нельзя закрыть.
    system: bool,
    /// Окно открыто по праву на настройки: его программа может их менять.
    trusted: bool,
    /// Окно свёрнуто: его нет на экране, но оно есть на панели задач.
    minimized: bool,
    /// Окно развёрнуто на весь экран: здесь его прежние место и размер.
    restore: Option<(i32, i32, usize, usize)>,
    /// Куда встанет окно, когда программа пришлёт память нового размера.
    place: Option<(i32, i32)>,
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
    /// Открыта панель быстрых настроек (по щелчку на часах).
    quick_open: bool,
    /// Выбрана русская раскладка клавиатуры.
    russian: bool,
    /// Кнопка выключения нажата один раз и ждёт подтверждения.
    power_armed: bool,
    /// Разница между временем по часам компьютера (секунды с 2000 года) и
    /// временем работы системы; пока драйвер часов молчит, её нет.
    clock_offset: Option<u64>,
    /// Настройки времени: часовой пояс в четвертях часа от UTC и 12-часовой вид.
    zone: i32,
    half_day: bool,
    /// Что разрешено Domovoy AI (биты `setting::AI_*`).
    ai: u64,
    windows: [Option<Window>; WINDOWS],
    /// Показанные окна от нижнего к верхнему. Верхнее окно — активное.
    order: [usize; WINDOWS],
    shown: usize,
    pointer: (i32, i32),
    buttons: u64,
    /// Окно, которое сейчас тащат мышью, и место, за которое его держат.
    dragged: Option<(usize, i32, i32)>,
    /// Окно, которое тянут за угол, и размер его содержимого, который
    /// получится, если отпустить кнопку сейчас.
    stretched: Option<(usize, i32, i32)>,
    /// Расстояние от указателя до угла окна в начале такого движения.
    stretch_hold: (i32, i32),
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

    /// Активное окно — верхнее; `NO_WINDOW`, если окон нет.
    fn active(&self) -> usize {
        if self.shown == 0 {
            NO_WINDOW
        } else {
            self.order[self.shown - 1]
        }
    }

    fn window(&self, index: usize) -> &Window {
        self.windows[index].as_ref().unwrap_or_else(|| exit(2))
    }

    fn is_shown(&self, index: usize) -> bool {
        self.order[..self.shown].contains(&index)
    }

    /// Есть ли у окна кнопка на панели задач: оно показано или свёрнуто.
    fn is_listed(&self, index: usize) -> bool {
        matches!(self.windows.get(index), Some(Some(window)) if window.surface.is_some())
    }

    /// Свернуть окно: оно исчезает с экрана и остаётся на панели задач.
    fn minimize(&mut self, index: usize) {
        let Some(place) = self.order[..self.shown].iter().position(|&shown| shown == index) else { return };
        self.order.copy_within(place + 1..self.shown, place);
        self.shown -= 1;
        self.dragged = None;
        if let Some(window) = self.windows[index].as_mut() {
            window.minimized = true;
        }
        self.compose(self.back.bounds());
        say!("window {} minimized", self.window(index).name());
    }

    /// Вернуть свёрнутое окно на экран, поверх остальных.
    fn restore(&mut self, index: usize) {
        if let Some(window) = self.windows[index].as_mut() {
            window.minimized = false;
        }
        self.order[self.shown] = index;
        self.shown += 1;
        self.compose(self.back.bounds());
        say!("window {} restored", self.window(index).name());
    }

    /// Развернуть окно на весь экран или вернуть прежний размер. Память окна
    /// принадлежит программе, поэтому служба только просит её сменить размер.
    fn toggle_maximized(&mut self, index: usize) {
        let (width, height) = (self.screen.width - 24, (self.height() - PANEL_HEIGHT - 12 - TITLE_HEIGHT) as usize);
        let Some(window) = self.windows[index].as_mut() else { return };
        let Some(surface) = &window.surface else { return };
        let (place, size) = match window.restore.take() {
            Some((x, y, width, height)) => ((x, y), (width, height)),
            None => {
                window.restore = Some((window.x, window.y, surface.width, surface.height));
                ((12, 12), (width, height))
            }
        };
        window.place = Some(place);
        post(window.events, screen::event::RESIZE | (size.1 as u64) << 16 | size.0 as u64);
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

    /// Панель быстрых настроек над часами и её элементы.
    fn quick(&self) -> Rect {
        Rect::new(self.width() - 12 - QUICK_WIDTH, self.height() - PANEL_HEIGHT - QUICK_HEIGHT, QUICK_WIDTH, QUICK_HEIGHT)
    }

    fn quick_toggle(&self) -> Toggle {
        let quick = self.quick();
        Toggle::new(quick.x + quick.width - 16 - 58, quick.y + 104, self.half_day)
    }

    fn quick_button(&self) -> Button {
        let quick = self.quick();
        Button::text(Rect::new(quick.x + 16, quick.y + 152, quick.width - 32, 36), "All settings")
    }

    /// Часы на панели задач: щелчок по ним открывает быстрые настройки.
    fn clock_pill(&self) -> Rect {
        let bar = self.panel();
        Rect::new(bar.x + bar.width - 127, bar.y + 7, 120, BUTTON)
    }

    fn toggle_quick(&mut self) {
        self.quick_open = !self.quick_open;
        let quick = self.quick();
        self.compose(Rect::new(quick.x - 40, quick.y - 40, quick.width + 80, quick.height + 80).union(self.panel()));
        say!("quick settings {}", if self.quick_open { "opened" } else { "closed" });
    }

    /// Текущее время с учётом часового пояса: секунды с начала 2000 года.
    fn now(&self) -> Option<u64> {
        self.clock_offset.map(|offset| (offset + time() / 100).saturating_add_signed(self.zone as i64 * 900))
    }

    /// Время так, как его просили показывать: в 24- или 12-часовом виде.
    fn time_text(&self, now: u64) -> Line {
        let mut text = Line::new();
        let (hour, minute) = (now / 3600 % 24, now / 60 % 60);
        let _ = if self.half_day {
            let half = if hour < 12 { "AM" } else { "PM" };
            core::fmt::write(&mut text, format_args!("{}:{:02} {}", (hour + 11) % 12 + 1, minute, half))
        } else {
            core::fmt::write(&mut text, format_args!("{:02}:{:02}", hour, minute))
        };
        text
    }

    fn draw_quick(&self) {
        const MONTHS: [&str; 12] = [
            "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
            "November", "December",
        ];
        let quick = self.quick();
        self.shadow(quick, 150);
        self.back.round_fill(quick.x - 1, quick.y - 1, quick.width + 2, quick.height + 2, 21, corner::ALL, EDGE);
        self.back.round_fill(quick.x, quick.y, quick.width, quick.height, 20, corner::ALL, PANEL);
        let mut date_line = Line::new();
        let (sign, quarters) = if self.zone < 0 { ('-', -self.zone) } else { ('+', self.zone) };
        match self.now() {
            Some(now) => {
                HEADING.draw(&self.back, quick.x + 20, quick.y + 14, TEXT, self.time_text(now).as_str());
                let (day, month) = date(now / 86400);
                let _ = core::fmt::write(
                    &mut date_line,
                    format_args!("{} {} · UTC{}{:02}:{:02}", day, MONTHS[month], sign, quarters / 4, quarters % 4 * 15),
                );
            }
            None => {
                HEADING.draw(&self.back, quick.x + 20, quick.y + 14, TEXT, "--:--");
                let _ = core::fmt::write(&mut date_line, format_args!("The clock has not answered yet"));
            }
        }
        UI.draw(&self.back, quick.x + 20, quick.y + 54, MUTED, date_line.as_str());
        ui::card(&self.back, Rect::new(quick.x + 16, quick.y + 92, quick.width - 32, 48));
        UI_BOLD.draw(&self.back, quick.x + 30, quick.y + 107, TEXT, "12-hour clock");
        self.quick_toggle().draw(&self.back);
        self.quick_button().draw(&self.back);
    }

    /// Отправить настройки оболочке, чтобы она сохранила их на диск.
    fn save(&self) {
        let zone = (self.zone - screen::setting::ZONE_MIN) as u64;
        post(KEYS, screen::SAVE | self.ai << 9 | (self.half_day as u64) << 8 | zone);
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
            let size = if window.restore.is_some() { Icon::Restore } else { Icon::Maximize };
            SMALL.draw(&self.back, right - 126, middle - 8, ICON, Icon::Minimize);
            SMALL.draw(&self.back, right - 82, middle - 8, ICON, size);
            if !window.system {
                SMALL.draw(&self.back, right - 38, middle - 8, ICON, Icon::Close);
            }
            self.back.blit_rounded(frame.x, frame.y + TITLE_HEIGHT, surface, RADIUS, corner::BOTTOM);
            // Уголок, за который окно тянут, чтобы изменить размер.
            let (right, bottom) = (frame.x + frame.width, frame.y + frame.height);
            for step in 0..3 {
                self.back.blend_fill(right - 8 - step * 4, bottom - 8, 2, 2, ICON, 150);
                self.back.blend_fill(right - 8, bottom - 8 - step * 4, 2, 2, ICON, 150);
            }
        }
        // Пока окно тянут за угол, показываем рамку будущего размера.
        if let Some((index, width, height)) = self.stretched {
            let (x, y, height) = (self.window(index).x, self.window(index).y, height + TITLE_HEIGHT);
            for (x, y, width, height) in [(x, y, width, 2), (x, y + height - 2, width, 2), (x, y, 2, height), (x + width - 2, y, 2, height)] {
                self.back.blend_fill(x, y, width, height, ACCENT, 200);
            }
        }

        if self.menu_open {
            self.draw_menu();
        }
        if self.quick_open {
            self.draw_quick();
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
        for index in (0..WINDOWS).filter(|&index| self.is_listed(index)) {
            let active = index == self.active();
            if active {
                self.back.round_fill(left, top, TASK_STEP - 8, BUTTON, BUTTON_RADIUS, corner::ALL, PILL);
            }
            let title = self.window(index).title();
            let ink = if active { TEXT } else { MUTED };
            SMALL.draw(&self.back, left + 12, top + 13, ink, Icon::of(title));
            UI.draw_bytes(&self.back, left + 36, top + 12, ink, &title[..title.len().min(11)]);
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
                let now = (offset + seconds).saturating_add_signed(self.zone as i64 * 900);
                let (day, month) = date(now / 86400);
                first = self.time_text(now);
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
        // Раскладка клавиатуры слева от часов; меняется по Alt+Shift.
        let layout = if self.russian { "RU" } else { "EN" };
        UI_BOLD.draw(&self.back, right - width - 16 - UI_BOLD.width(layout), top + 13, MUTED, layout);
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
            LARGE.draw_centered(&self.back, tile, cell.y + 12, 48, TEXT, Icon::of(name.as_bytes()));
            UI.draw(&self.back, cell.x + (cell.width - UI.width(name)) / 2, cell.y + 66, TEXT, name);
            UI.draw(&self.back, cell.x + (cell.width - UI.width(origin)) / 2, cell.y + 86, MUTED, origin);
        }
        let line = menu.y + 178;
        self.back.fill(menu.x + 20, line, menu.width - 40, 1, EDGE);
        self.back.round_fill(menu.x + 20, line + 15, 36, 36, 18, corner::ALL, ACCENT);
        SMALL.draw_centered(&self.back, menu.x + 20, line + 15, 36, INK, Icon::User);
        UI_BOLD.draw(&self.back, menu.x + 68, line + 24, TEXT, "User");
        // Кнопка выключения: первый щелчок спрашивает, второй выключает.
        let button = self.power_button();
        let (ground, ink) = if self.power_armed { (ACCENT, INK) } else { (TILE, TEXT) };
        self.back.round_fill(button.x, button.y, button.width, button.height, 12, corner::ALL, ground);
        LARGE.draw_centered(&self.back, button.x, button.y, button.width, ink, Icon::Power);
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
        if self.active() == index || !self.is_shown(index) {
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
    fn open(&mut self, events: u64, opener: u64) {
        let (system, trusted) = (opener == screen::BADGE_SYSTEM, opener == screen::BADGE_SETTINGS);
        let badge = screen::BADGE_WINDOWS + self.opened;
        let link = derive_badged(INBOX, rights::SEND, badge);
        let free = self.windows.iter().position(|window| window.is_none());
        let time = self.ai << 48 | (self.half_day as u64) << 39 | ((self.zone - screen::setting::ZONE_MIN) as u64) << 32;
        let size = time | (self.screen.height as u64) << 16 | self.screen.width as u64;
        match (free, link) {
            (Some(index), Some(link)) if post_right(events, screen::event::OPENED | size, link) => {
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
                    system,
                    trusted,
                    minimized: false,
                    restore: None,
                    place: None,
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
        let bytes = width * height * 4;
        // Памяти должно хватать на заявленный размер: иначе служба вышла бы
        // за её пределы.
        let fits = (64..=self.screen.width).contains(&width)
            && (32..=self.screen.height).contains(&height)
            && memory_size(memory).is_some_and(|pages| pages as usize * 4096 >= bytes + screen::TITLE_LENGTH);
        let pixels = if fits && self.windows[index].is_some() { memory_map(memory) } else { None };
        let Some(pixels) = pixels else {
            drop_right(memory);
            return;
        };
        let surface = Surface::new(pixels as *mut u32, width, height);
        if self.is_listed(index) {
            // Программа сменила размер окна: прежняя память больше не нужна.
            let Some(window) = self.windows[index].as_mut() else { return };
            memory_unmap(window.memory);
            drop_right(window.memory);
            window.surface = Some(surface);
            window.memory = memory;
            if let Some((x, y)) = window.place.take() {
                (window.x, window.y) = (x, y);
            }
            self.compose(self.back.bounds());
            say!("window {} resized to {}x{}", self.window(index).name(), width, height);
            return;
        }
        // Большие окна встают посередине у верхнего края, небольшие —
        // лесенкой справа.
        let small = |index: &usize| self.window(*index).size().0 * 2 <= self.width();
        let step = 32 * self.order[..self.shown].iter().filter(|index| small(index)).count() as i32;
        let (x, y) = if width as i32 * 2 > self.width() {
            ((self.width() - width as i32) / 2, 28)
        } else {
            (self.width() - width as i32 - 72 - step, 96 + step)
        };
        let Some(window) = self.windows[index].as_mut() else { return };
        let title = unsafe { core::slice::from_raw_parts(pixels.add(bytes), screen::TITLE_LENGTH) };
        window.title_length = title.iter().position(|&byte| !byte.is_ascii_graphic() && byte != b' ').unwrap_or(title.len());
        window.title[..window.title_length].copy_from_slice(&title[..window.title_length]);
        window.surface = Some(surface);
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
        // Память окна больше не нужна: убираем её из своей области и
        // отказываемся от права, чтобы система могла её освободить.
        memory_unmap(window.memory);
        drop_right(window.memory);
        if let Some(place) = self.order[..self.shown].iter().position(|&shown| shown == index) {
            self.order.copy_within(place + 1..self.shown, place);
            self.shown -= 1;
            self.dragged = None;
            self.compose(self.back.bounds());
        }
        say!("window {} {}", window.name(), reason);
    }

    /// Настройку меняет программа из окна, открытого по праву на настройки.
    /// Остальным отказываем. Новые настройки уходят оболочке на сохранение.
    fn set_from(&mut self, index: usize, key: u64, value: u64) {
        if !self.window(index).trusted {
            say!("window {} may not change settings", self.window(index).name());
            return;
        }
        self.set(key, value);
        self.save();
    }

    fn set(&mut self, key: u64, value: u64) {
        use screen::setting::{AI, AI_ALL, AI_HINTS, AI_NETWORK, HALF_DAY, ZONE, ZONE_MAX, ZONE_MIN};
        match key {
            ZONE if value as i32 <= ZONE_MAX - ZONE_MIN => {
                self.zone = value as i32 + ZONE_MIN;
                let (sign, quarters) = if self.zone < 0 { ('-', -self.zone) } else { ('+', self.zone) };
                say!("time zone set to UTC{}{:02}:{:02}", sign, quarters / 4, quarters % 4 * 15);
            }
            HALF_DAY => {
                self.half_day = value != 0;
                say!("clock shows {} hours", if self.half_day { 12 } else { 24 });
            }
            AI => {
                self.ai = value & AI_ALL;
                let word = |bit| if self.ai & bit != 0 { "allowed" } else { "off" };
                say!("ai permissions: network {}, hints {}", word(AI_NETWORK), word(AI_HINTS));
            }
            _ => return,
        }
        self.compose(self.panel());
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
        if buttons & 1 == 0 {
            if let Some((index, width, height)) = self.stretched.take() {
                // Кнопку отпустили: просим программу сменить размер окна.
                if let Some(window) = self.windows[index].as_mut() {
                    window.restore = None;
                    post(window.events, screen::event::RESIZE | (height as u64) << 16 | width as u64);
                }
                self.compose(self.back.bounds());
            }
        }
        if pressed {
            self.on_press(x, y);
        } else if let Some((index, ..)) = self.stretched {
            let window = self.window(index);
            let (width, height) = (
                (x + self.stretch_hold.0 - window.x).clamp(MIN_WIDTH, self.width()),
                (y + self.stretch_hold.1 - window.y - TITLE_HEIGHT).clamp(MIN_HEIGHT, self.height() - PANEL_HEIGHT - TITLE_HEIGHT),
            );
            if self.stretched != Some((index, width, height)) {
                self.stretched = Some((index, width, height));
                self.compose(self.back.bounds());
            }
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
        if self.quick_open {
            // Быстрые настройки: переключатель меняет вид часов, кнопка
            // открывает программу настроек, щелчок мимо закрывает панель.
            let inside = self.quick().contains(x, y);
            if self.quick_toggle().click(x, y) {
                self.set(screen::setting::HALF_DAY, !self.half_day as u64);
                self.save();
                self.compose(self.quick());
                return;
            }
            if self.quick_button().hit(x, y) {
                say!("quick settings: opening Settings");
                post(KEYS, screen::LAUNCH | 1);
            } else if inside {
                return;
            }
            self.toggle_quick();
            if inside || self.clock_pill().contains(x, y) {
                return;
            }
        } else if self.clock_pill().contains(x, y) && !self.menu_open {
            self.toggle_quick();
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
                Some((_, _, None)) => {
                    let system = (0..WINDOWS).find(|&index| matches!(&self.windows[index], Some(window) if window.system));
                    self.raise(system.unwrap_or(NO_WINDOW));
                }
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
            // Кнопка возвращает свёрнутое окно, сворачивает активное и
            // поднимает наверх любое другое.
            let listed = (0..WINDOWS).filter(|&index| self.is_listed(index)).nth(task.max(0) as usize);
            match listed.filter(|_| x >= TASKS_LEFT) {
                Some(index) if !self.is_shown(index) => self.restore(index),
                Some(index) if index == self.active() => self.minimize(index),
                Some(index) => self.raise(index),
                None => {}
            }
            return;
        }
        let hit = self.order[..self.shown].iter().rev().find(|&&index| self.window(index).frame().contains(x, y));
        let Some(&index) = hit else { return };
        self.raise(index);
        let window = self.window(index);
        let frame = window.frame();
        if x >= frame.x + frame.width - 18 && y >= frame.y + frame.height - 18 {
            // Правый нижний угол: окно тянут, чтобы изменить размер.
            self.stretched = Some((index, frame.width, frame.height - TITLE_HEIGHT));
            self.stretch_hold = (frame.x + frame.width - x, frame.y + frame.height - y);
        } else if y >= frame.y + TITLE_HEIGHT {
            // Щелчок внутри окна достаётся его программе.
            post(window.events, screen::event::CLICK | ((y - frame.y - TITLE_HEIGHT) as u64) << 16 | (x - frame.x) as u64);
        } else if x >= frame.x + frame.width - 52 {
            // Кнопка закрытия. Окна системных программ не закрываются.
            if !window.system {
                self.remove(index, "closed");
            }
        } else if x >= frame.x + frame.width - 96 {
            self.toggle_maximized(index);
        } else if x >= frame.x + frame.width - 140 {
            self.minimize(index);
        } else {
            self.dragged = Some((index, x - frame.x, y - frame.y));
        }
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(screen) = screen_take(SCREEN) else { return 1 };
    if screen.width < 640 || screen.height < 480 {
        return 1;
    }
    let (width, height) = (screen.width, screen.height);
    let (Some(back), Some(wallpaper)) = (surface_create(width, height), surface_create(width, height)) else { return 1 };
    draw_wallpaper(&wallpaper);
    let mut desktop = Desktop {
        screen,
        back,
        wallpaper,
        menu_open: false,
        quick_open: false,
        russian: false,
        power_armed: false,
        clock_offset: None,
        zone: 0,
        half_day: false,
        ai: screen::setting::AI_ALL,
        windows: [const { None }; WINDOWS],
        order: [0; WINDOWS],
        shown: 0,
        pointer: (width as i32 / 2, height as i32 / 2),
        buttons: 0,
        dragged: None,
        stretched: None,
        stretch_hold: (0, 0),
        opened: 0,
    };
    desktop.compose(desktop.back.bounds());
    say!("desktop ready, {}x{}", width, height);
    timer(INBOX, 100);

    while let Some(message) = receive_message(INBOX) {
        let word = message.word;
        if word >= note::BASE {
            if word & note::TIMER != 0 {
                desktop.sweep();
                // Часы на панели задач.
                let panel = desktop.panel();
                desktop.compose(Rect::new(panel.x + panel.width - 200, panel.y, 200, panel.height));
                if desktop.quick_open {
                    desktop.compose(desktop.quick());
                }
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
                (Some(right), _) if word & screen::OPEN != 0 => desktop.open(right, message.badge),
                (Some(right), Some(index)) if word & screen::SURFACE != 0 => {
                    desktop.attach(index, (word & 0xFFFF) as usize, (word >> 16 & 0xFFFF) as usize, right)
                }
                (Some(right), _) => {
                    drop_right(right);
                }
                (None, Some(index)) if word & screen::DAMAGE != 0 && desktop.is_shown(index) => {
                    let (top, rows) = ((word & 0xFFFF) as i32, (word >> 16 & 0xFFFF) as i32);
                    if rows == 0 {
                        desktop.compose(desktop.window(index).frame());
                    } else {
                        desktop.compose_window(index, Rect::new(0, top, desktop.window(index).size().0, rows));
                    }
                }
                (None, Some(index)) if word & screen::CLOSE != 0 => desktop.remove(index, "closed by its program"),
                (None, Some(index)) if word & screen::SETTING != 0 => desktop.set_from(index, word >> 16 & 0xFF, word & 0xFFFF),
                // Оболочка возвращает настройки, сохранённые на диске.
                (None, None) if word & screen::SETTING != 0 && message.badge == screen::BADGE_SETTINGS => {
                    desktop.set(word >> 16 & 0xFF, word & 0xFFFF)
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
        if word & screen::LAYOUT != 0 {
            desktop.russian = word & 1 != 0;
            desktop.compose(desktop.panel());
            say!("keyboard layout: {}", if desktop.russian { "RU" } else { "EN" });
            continue;
        }
        // Набранный символ достаётся программе активного окна.
        let active = desktop.active();
        if active != NO_WINDOW {
            post(desktop.window(active).events, screen::event::KEY | word & screen::SYMBOL);
        }
    }
    0
}
