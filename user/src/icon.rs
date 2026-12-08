//! Значки интерфейса.
//!
//! Значки нарисованы заранее (скрипт `tools/icons/make.py`) в двух размерах.
//! В файле у каждой точки значка своя плотность, цвет задаёт тот, кто рисует.

use crate::draw::Surface;

/// Мелкие значки: кнопки окон, панель задач.
pub static SMALL: Icons = Icons::new(include_bytes!("../../assets/icons/icons-16.dicn"));
/// Крупные значки: плитки меню.
pub static LARGE: Icons = Icons::new(include_bytes!("../../assets/icons/icons-24.dicn"));

/// Порядок повторяет список `ICONS` в скрипте.
#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Terminal,
    Info,
    Power,
    Minimize,
    Maximize,
    Restore,
    Close,
    User,
    App,
    Settings,
    Plus,
    Ai,
}

impl Icon {
    /// Значок программы по её названию; для незнакомых — общий значок окна.
    pub fn of(name: &[u8]) -> Icon {
        match name {
            b"Terminal" => Icon::Terminal,
            b"About" => Icon::Info,
            b"Settings" => Icon::Settings,
            b"Domovoy AI" => Icon::Ai,
            _ => Icon::App,
        }
    }
}

const HEADER: usize = 8;

pub struct Icons {
    data: &'static [u8],
}

impl Icons {
    pub const fn new(data: &'static [u8]) -> Self {
        Icons { data }
    }

    /// Сторона значка в точках.
    pub fn size(&self) -> i32 {
        (self.data[4] as usize | (self.data[5] as usize) << 8) as i32
    }

    /// Нарисовать значок цветом `color`. (x, y) — левый верхний угол.
    pub fn draw(&self, surface: &Surface, x: i32, y: i32, color: u32, icon: Icon) {
        let size = self.size() as usize;
        let Some(pixels) = self.data.get(HEADER + icon as usize * size * size..).and_then(|rest| rest.get(..size * size)) else {
            return;
        };
        for (row, line) in pixels.chunks(size).enumerate() {
            for (column, &alpha) in line.iter().enumerate().filter(|(_, alpha)| **alpha != 0) {
                surface.blend(x + column as i32, y + row as i32, color, alpha as u32);
            }
        }
    }

    /// То же, но по центру квадрата со стороной `side`.
    pub fn draw_centered(&self, surface: &Surface, x: i32, y: i32, side: i32, color: u32, icon: Icon) {
        let shift = (side - self.size()) / 2;
        self.draw(surface, x + shift, y + shift, color, icon);
    }
}
