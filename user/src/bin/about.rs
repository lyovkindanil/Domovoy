//! about — первая программа с собственным окном.
//!
//! Окно — участок общей памяти: программа рисует в нём сама и сообщает
//! службе экрана, что содержимое изменилось. Экрана целиком у неё нет, и
//! чужие окна она не видит.
#![no_std]
#![no_main]

use domovoy_user::draw::Surface;
use domovoy_user::*;

const WINDOW: u64 = 0;
const SCREEN: u64 = 1;

const BACKGROUND: u32 = 0x151A24;
const TEXT: u32 = 0xE6E8EC;
const MUTED: u32 = 0x8A93A3;
const ACCENT: u32 = 0xF2A65A;

#[no_mangle]
pub fn main() -> u64 {
    let (Some(memory), Some(ticks)) = (memory_map(WINDOW), endpoint_create()) else { return 1 };
    let window = Surface::new(memory as *mut u32, screen::ABOUT_WIDTH, screen::ABOUT_HEIGHT);
    let width = window.width as i32;
    window.fill(0, 0, width, window.height as i32, BACKGROUND);
    window.fill(24, 24, 40, 40, ACCENT);
    window.text(35, 30, 4, 0x1A1206, b"D");
    window.text(80, 26, 3, TEXT, b"Domovoy");
    window.text(80, 54, 1, MUTED, b"version 0.3, phase 3: graphics");
    window.fill(24, 84, width - 48, 1, 0x343D4D);
    window.text(24, 100, 2, MUTED, b"this window is drawn by");
    window.text(24, 122, 2, MUTED, b"a separate program");
    say!("window drawn");

    loop {
        let seconds = time() / 100;
        let mut line = Line::new();
        let _ = core::fmt::write(
            &mut line,
            format_args!("uptime {:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60),
        );
        window.fill(24, 156, width - 48, 20, BACKGROUND);
        window.text(24, 158, 2, ACCENT, line.as_str().as_bytes());
        if !send(SCREEN, screen::DAMAGE | screen::ABOUT_WINDOW) {
            return 1;
        }
        timer(ticks, 100);
        if receive(ticks).is_none() {
            return 1;
        }
    }
}
