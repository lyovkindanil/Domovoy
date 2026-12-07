//! about — первая программа с собственным окном. Лежит на диске и
//! запускается командой оболочки `open about`.
//!
//! Окно она просит у службы экрана: получает участок памяти, рисует в нём
//! сама и сообщает, когда содержимое изменилось. Экрана целиком у неё нет, и
//! чужие окна она не видит. Нажатия клавиш приходят ей, только пока её окно
//! активно.
#![no_std]
#![no_main]

use domovoy_user::draw::corner;
use domovoy_user::screen::{event, Window};
use domovoy_user::text::{HEADING, UI, UI_BOLD};
use domovoy_user::*;

/// Право открывать окна, выданное оболочкой.
const WINDOWS: u64 = 0;

const BACKGROUND: u32 = 0x1A1F29;
const TEXT: u32 = 0xECEEF2;
const MUTED: u32 = 0xA3ABB8;
const ACCENT: u32 = 0xF2A65A;

#[no_mangle]
pub fn main() -> u64 {
    let Some(window) = Window::open(WINDOWS, "About", 360, 196) else {
        say!("cannot open a window");
        return 1;
    };
    let surface = &window.surface;
    let width = surface.width as i32;
    surface.fill(0, 0, width, surface.height as i32, BACKGROUND);
    surface.round_fill(24, 22, 44, 44, 11, corner::ALL, ACCENT);
    HEADING.draw(surface, 24 + (44 - HEADING.width("D")) / 2, 26, 0x1A1206, "D");
    HEADING.draw(surface, 84, 18, TEXT, "Domovoy");
    UI.draw(surface, 85, 52, MUTED, "Version 0.3 · phase 3: graphics");
    surface.fill(24, 84, width - 48, 1, 0x2C3442);
    UI.draw(surface, 24, 98, MUTED, "This window is drawn by a separate program");
    UI.draw(surface, 24, 118, MUTED, "that asked the screen service for it.");
    say!("window opened");

    let mut last_key = b'-';
    loop {
        let seconds = time() / 100;
        let mut line = Line::new();
        let _ = core::fmt::write(
            &mut line,
            format_args!("uptime {:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60),
        );
        surface.fill(24, 144, width - 48, 40, BACKGROUND);
        let end = UI.draw(surface, 24, 146, MUTED, "Uptime  ");
        UI_BOLD.draw(surface, end, 146, ACCENT, &line.as_str()[7..]);
        let end = UI.draw(surface, 24, 166, MUTED, "Last key  ");
        UI_BOLD.draw_bytes(surface, end, 166, TEXT, &[last_key]);
        if !window.show() {
            return 1;
        }
        timer(window.events, 100);
        let Some(word) = receive(window.events) else { return 1 };
        if word >= note::BASE {
            continue;
        }
        if word & event::CLOSED != 0 {
            say!("window closed, exiting");
            return 0;
        }
        if word & event::KEY != 0 {
            last_key = word as u8;
            if last_key == b'q' {
                // Выходим, не закрыв окно: служба экрана уберёт его сама.
                say!("quitting and leaving the window behind");
                return 0;
            }
            if last_key == b's' {
                // Проверка защиты: менять настройки системы этой программе
                // не разрешено, служба экрана должна отказать.
                window.set(screen::setting::HALF_DAY, 1);
            }
            if last_key.is_ascii_graphic() {
                say!("key {}", last_key as char);
            }
        }
    }
}
