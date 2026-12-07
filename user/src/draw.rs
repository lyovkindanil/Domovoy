//! Рисование в участок памяти: прямоугольники, текст и копирование одной
//! поверхности в другую. Этим пользуются и служба экрана, и программы,
//! которые рисуют содержимое своих окон.

use crate::font::{glyph, GLYPH_WIDTH};

/// Прямоугольник на экране. Пустой, если ширина или высота не больше нуля.
#[derive(Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Rect { x, y, width, height }
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    /// Общая часть двух прямоугольников.
    pub fn intersect(&self, other: Rect) -> Rect {
        let (left, top) = (self.x.max(other.x), self.y.max(other.y));
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        Rect::new(left, top, right - left, bottom - top)
    }

    /// Наименьший прямоугольник, в который входят оба.
    pub fn union(&self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        let (left, top) = (self.x.min(other.x), self.y.min(other.y));
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Rect::new(left, top, right - left, bottom - top)
    }
}

/// Поверхность: прямоугольник точек в памяти, строка за строкой.
pub struct Surface {
    pub pixels: *mut u32,
    pub width: usize,
    pub height: usize,
    /// Рисование не выходит за этот прямоугольник.
    pub clip: Rect,
}

impl Surface {
    pub fn new(pixels: *mut u32, width: usize, height: usize) -> Self {
        Surface { pixels, width, height, clip: Rect::new(0, 0, width as i32, height as i32) }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    /// Ограничить рисование прямоугольником (в пределах поверхности).
    pub fn set_clip(&mut self, clip: Rect) {
        self.clip = clip.intersect(self.bounds());
    }

    pub fn fill(&self, x: i32, y: i32, width: i32, height: i32, color: u32) {
        let area = Rect::new(x, y, width, height).intersect(self.clip);
        if area.is_empty() {
            return;
        }
        for row in area.y..area.y + area.height {
            let start = unsafe { self.pixels.add(row as usize * self.width + area.x as usize) };
            unsafe { core::slice::from_raw_parts_mut(start, area.width as usize).fill(color) };
        }
    }

    pub fn text(&self, x: i32, y: i32, scale: i32, color: u32, text: &[u8]) {
        let step = (GLYPH_WIDTH as i32 + 1) * scale;
        for (position, &symbol) in text.iter().enumerate() {
            let left = x + position as i32 * step;
            if left + step <= self.clip.x || left >= self.clip.x + self.clip.width {
                continue;
            }
            for (row, bits) in glyph(symbol).iter().enumerate() {
                for column in 0..GLYPH_WIDTH {
                    if bits >> (GLYPH_WIDTH - 1 - column) & 1 == 1 {
                        self.fill(left + column as i32 * scale, y + row as i32 * scale, scale, scale, color);
                    }
                }
            }
        }
    }

    /// Скопировать другую поверхность целиком так, чтобы её левый верхний
    /// угол оказался в точке (x, y).
    pub fn blit(&self, x: i32, y: i32, source: &Surface) {
        let area = Rect::new(x, y, source.width as i32, source.height as i32).intersect(self.clip);
        if area.is_empty() {
            return;
        }
        for row in area.y..area.y + area.height {
            unsafe {
                let from = source.pixels.add((row - y) as usize * source.width + (area.x - x) as usize);
                let to = self.pixels.add(row as usize * self.width + area.x as usize);
                core::ptr::copy_nonoverlapping(from, to, area.width as usize);
            }
        }
    }
}
