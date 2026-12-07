//! about — первая программа с собственным окном. Лежит на диске и
//! запускается командой оболочки `open about`.
//!
//! Окно она просит у службы экрана: получает участок памяти, рисует в нём
//! сама и сообщает, когда содержимое изменилось. Экрана целиком у неё нет, и
//! чужие окна она не видит. Нажатия клавиш приходят ей, только пока её окно
//! активно.
#![no_std]
#![no_main]

use domovoy_user::screen::{event, Window};
use domovoy_user::*;

/// Право открывать окна, выданное оболочкой.
const WINDOWS: u64 = 0;

const BACKGROUND: u32 = 0x151A24;
const TEXT: u32 = 0xE6E8EC;
const MUTED: u32 = 0x8A93A3;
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
    surface.fill(24, 20, 40, 40, ACCENT);
    surface.text(35, 26, 4, 0x1A1206, b"D");
    surface.text(80, 22, 3, TEXT, b"Domovoy");
    surface.text(80, 50, 1, MUTED, b"version 0.3, phase 3: graphics");
    surface.fill(24, 76, width - 48, 1, 0x343D4D);
    surface.text(24, 90, 2, MUTED, b"this window is drawn by");
    surface.text(24, 110, 2, MUTED, b"a separate program");
    say!("window opened");

    let mut last_key = b'-';
    loop {
        let seconds = time() / 100;
        let mut line = Line::new();
        let _ = core::fmt::write(
            &mut line,
            format_args!("uptime {:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60),
        );
        surface.fill(24, 138, width - 48, 44, BACKGROUND);
        surface.text(24, 140, 2, ACCENT, line.as_str().as_bytes());
        surface.text(24, 164, 2, MUTED, b"last key:");
        surface.text(144, 164, 2, TEXT, &[last_key]);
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
            if last_key.is_ascii_graphic() {
                say!("key {}", last_key as char);
            }
        }
    }
}
