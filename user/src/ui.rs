//! Готовые элементы интерфейса для программ: карточки, кнопки, переключатели.
//!
//! Элемент — это место в окне и состояние. Программа сама решает, где он
//! стоит, рисует его в своём окне и по щелчку спрашивает, попали ли в него.
//! Цвета у всех программ общие, чтобы окна выглядели одной системой.

use crate::draw::{corner, Rect, Surface};
use crate::icon::{Icon, SMALL};
use crate::text::{UI, UI_BOLD};

/// Цвета системы.
pub mod theme {
    pub const WINDOW: u32 = 0x1A1F29;
    pub const CARD: u32 = 0x232A37;
    pub const CONTROL: u32 = 0x2A3241;
    pub const EDGE: u32 = 0x343D4D;
    pub const TEXT: u32 = 0xECEEF2;
    pub const MUTED: u32 = 0xA3ABB8;
    pub const ACCENT: u32 = 0xF2A65A;
    /// Цвет текста и значков поверх акцентного цвета.
    pub const INK: u32 = 0x1A1206;
}
use theme::*;

/// Карточка: скруглённая подложка, на которой стоит строка настроек.
pub fn card(surface: &Surface, area: Rect) {
    surface.round_fill(area.x, area.y, area.width, area.height, 12, corner::ALL, CARD);
}

/// Строка из названия и пояснения под ним, как в списках настроек.
pub fn caption(surface: &Surface, x: i32, y: i32, title: &str, note: &str) {
    UI_BOLD.draw(surface, x, y, TEXT, title);
    UI.draw(surface, x, y + 20, MUTED, note);
}

/// Кнопка со значком, с надписью или с тем и другим.
pub struct Button {
    pub area: Rect,
    pub icon: Option<Icon>,
    pub label: &'static str,
    /// Главная кнопка окна красится акцентным цветом.
    pub accent: bool,
}

impl Button {
    pub const fn icon(area: Rect, icon: Icon) -> Self {
        Button { area, icon: Some(icon), label: "", accent: false }
    }

    pub const fn text(area: Rect, label: &'static str) -> Self {
        Button { area, icon: None, label, accent: false }
    }

    pub fn draw(&self, surface: &Surface) {
        let Rect { x, y, width, height } = self.area;
        let (ground, ink) = if self.accent { (ACCENT, INK) } else { (CONTROL, TEXT) };
        surface.round_fill(x, y, width, height, 10, corner::ALL, ground);
        let icon = if self.icon.is_some() { SMALL.size() } else { 0 };
        let gap = if icon != 0 && !self.label.is_empty() { 8 } else { 0 };
        let mut pen = x + (width - icon - gap - UI_BOLD.width(self.label)) / 2;
        if let Some(picture) = self.icon {
            SMALL.draw(surface, pen, y + (height - icon) / 2, ink, picture);
            pen += icon + gap;
        }
        UI_BOLD.draw(surface, pen, y + (height - UI_BOLD.line_height()) / 2 + 1, ink, self.label);
    }

    pub fn hit(&self, x: i32, y: i32) -> bool {
        self.area.contains(x, y)
    }
}

/// Переключатель «включено — выключено».
pub struct Toggle {
    pub area: Rect,
    pub on: bool,
}

impl Toggle {
    pub const WIDTH: i32 = 44;
    pub const HEIGHT: i32 = 24;

    pub const fn new(x: i32, y: i32, on: bool) -> Self {
        Toggle { area: Rect::new(x, y, Self::WIDTH, Self::HEIGHT), on }
    }

    pub fn draw(&self, surface: &Surface) {
        let Rect { x, y, width, height } = self.area;
        surface.round_fill(x, y, width, height, height / 2, corner::ALL, if self.on { ACCENT } else { EDGE });
        let knob = if self.on { x + width - height + 3 } else { x + 3 };
        surface.round_fill(knob, y + 3, height - 6, height - 6, (height - 6) / 2, corner::ALL, if self.on { INK } else { TEXT });
    }

    /// Щелчок: если попали, состояние меняется на обратное.
    pub fn click(&mut self, x: i32, y: i32) -> bool {
        let hit = self.area.contains(x, y);
        self.on ^= hit;
        hit
    }
}
