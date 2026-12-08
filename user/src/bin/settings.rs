//! settings — настройки системы. Лежит на диске, запускается из меню «Пуск»
//! или командой оболочки `open settings`.
//!
//! Первая программа, собранная из готовых элементов интерфейса (`ui`).
//! Настройки она сама не хранит: о каждой перемене сообщает службе экрана,
//! и та сразу показывает время по-новому.
#![no_std]
#![no_main]

use domovoy_user::draw::{Rect, Surface};
use domovoy_user::icon::Icon;
use domovoy_user::screen::{event, setting, Request};
use domovoy_user::text::{HEADING, UI, UI_BOLD};
use domovoy_user::ui::{self, theme, Button, Toggle};
use domovoy_user::*;

/// Право открывать окна, выданное оболочкой.
const WINDOWS: u64 = 0;

const WIDTH: i32 = 420;
const HEIGHT: i32 = 420;
const ZONE_CARD: Rect = Rect::new(24, 64, WIDTH - 48, 56);
const CLOCK_CARD: Rect = Rect::new(24, 132, WIDTH - 48, 56);
/// Что разрешено Domovoy AI: вопросы модели по сети и подсказки ядру.
const NETWORK_CARD: Rect = Rect::new(24, 236, WIDTH - 48, 56);
const HINTS_CARD: Rect = Rect::new(24, 304, WIDTH - 48, 56);

struct Settings {
    /// Часовой пояс: сдвиг от UTC в четвертях часа.
    zone: i32,
    earlier: Button,
    later: Button,
    half_day: Toggle,
    network: Toggle,
    hints: Toggle,
}

impl Settings {
    fn draw(&self, surface: &Surface) {
        surface.fill(0, 0, WIDTH, HEIGHT, theme::WINDOW);
        HEADING.draw(surface, 24, 16, theme::TEXT, "Settings");
        ui::card(surface, ZONE_CARD);
        let mut zone = Line::new();
        let (sign, quarters) = if self.zone < 0 { ('-', -self.zone) } else { ('+', self.zone) };
        let _ = core::fmt::write(&mut zone, format_args!("UTC{}{:02}:{:02}", sign, quarters / 4, quarters % 4 * 15));
        ui::caption(surface, ZONE_CARD.x + 16, ZONE_CARD.y + 9, "Time zone", zone.as_str());
        self.earlier.draw(surface);
        self.later.draw(surface);
        ui::card(surface, CLOCK_CARD);
        ui::caption(surface, CLOCK_CARD.x + 16, CLOCK_CARD.y + 9, "12-hour clock", "Show time as 1:30 PM");
        self.half_day.draw(surface);
        UI_BOLD.draw(surface, 24, 206, theme::TEXT, "Domovoy AI may");
        ui::card(surface, NETWORK_CARD);
        let note = if self.network.on { "Questions go out encrypted" } else { "Local only: nothing leaves this device" };
        ui::caption(surface, NETWORK_CARD.x + 16, NETWORK_CARD.y + 9, "Ask Claude over the network", note);
        self.network.draw(surface);
        ui::card(surface, HINTS_CARD);
        ui::caption(surface, HINTS_CARD.x + 16, HINTS_CARD.y + 9, "Speed up new programs", "A short priority boost at start");
        self.hints.draw(surface);
        UI.draw(surface, 24, 380, theme::MUTED, "Changes apply at once. They are kept on disk.");
    }

    fn shift(&mut self, hours: i32) -> bool {
        let zone = (self.zone + hours * 4).clamp(setting::ZONE_MIN, setting::ZONE_MAX);
        let changed = zone != self.zone;
        self.zone = zone;
        changed
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(request) = Request::new(WINDOWS) else {
        say!("cannot open a window");
        return 1;
    };
    let mut settings = Settings {
        zone: request.zone,
        earlier: Button::icon(Rect::new(ZONE_CARD.x + ZONE_CARD.width - 88, ZONE_CARD.y + 10, 36, 36), Icon::Minimize),
        later: Button::icon(Rect::new(ZONE_CARD.x + ZONE_CARD.width - 44, ZONE_CARD.y + 10, 36, 36), Icon::Plus),
        half_day: Toggle::new(CLOCK_CARD.x + CLOCK_CARD.width - 60, CLOCK_CARD.y + 16, request.half_day),
        network: Toggle::new(NETWORK_CARD.x + NETWORK_CARD.width - 60, NETWORK_CARD.y + 16, request.ai & setting::AI_NETWORK != 0),
        hints: Toggle::new(HINTS_CARD.x + HINTS_CARD.width - 60, HINTS_CARD.y + 16, request.ai & setting::AI_HINTS != 0),
    };
    let Some(window) = request.create("Settings", WIDTH as usize, HEIGHT as usize) else {
        say!("cannot open a window");
        return 1;
    };
    loop {
        settings.draw(&window.surface);
        if !window.show() {
            return 1;
        }
        let Some(word) = receive(window.events) else { return 1 };
        if word >= note::BASE {
            continue;
        }
        if word & event::CLOSED != 0 {
            return 0;
        }
        let (x, y) = ((word & 0xFFFF) as i32, (word >> 16 & 0xFFFF) as i32);
        let click = word & event::CLICK != 0;
        let key = if word & event::KEY != 0 { word as u8 } else { 0 };
        if key == b'q' {
            // Клавиша q закрывает окно: программа сама просит убрать его.
            window.close();
            return 0;
        }
        let hours = match key {
            b'=' | b'+' => 1,
            b'-' => -1,
            _ if click && settings.later.hit(x, y) => 1,
            _ if click && settings.earlier.hit(x, y) => -1,
            _ => 0,
        };
        if hours != 0 && settings.shift(hours) {
            window.set(setting::ZONE, (settings.zone - setting::ZONE_MIN) as u64);
        }
        if (click && settings.half_day.click(x, y)) || key == b'h' {
            settings.half_day.on ^= key == b'h';
            window.set(setting::HALF_DAY, settings.half_day.on as u64);
        }
        // Разрешения Domovoy AI: клавиши n (сеть) и p (подсказки) или щелчок.
        let network = (click && settings.network.click(x, y)) || key == b'n';
        let hints = (click && settings.hints.click(x, y)) || key == b'p';
        if network || hints {
            settings.network.on ^= key == b'n';
            settings.hints.on ^= key == b'p';
            let allowed = if settings.network.on { setting::AI_NETWORK } else { 0 } | if settings.hints.on { setting::AI_HINTS } else { 0 };
            window.set(setting::AI, allowed);
        }
    }
}
