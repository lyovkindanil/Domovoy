//! Ранняя графическая консоль: рисует текст прямо в кадровый буфер,
//! полученный от UEFI. Драйверы видеокарты для неё не нужны.

use crate::font::{glyph, GLYPH_HEIGHT, GLYPH_WIDTH};
use core::fmt;

/// Описание кадрового буфера, переданное загрузочным кодом.
#[derive(Clone, Copy)]
pub struct FramebufferInfo {
    pub base: *mut u32,
    pub width: usize,
    pub height: usize,
    /// Число пикселей в одной строке памяти (может быть больше ширины).
    pub stride: usize,
    /// true — порядок байтов «синий, зелёный, красный», false — «красный, зелёный, синий».
    pub bgr: bool,
}

/// Цвет в виде 0xRRGGBB.
pub type Color = u32;

pub const BACKGROUND: Color = 0x10141C;
pub const TEXT: Color = 0xE6E8EC;
pub const MUTED: Color = 0x8A93A3;
pub const ACCENT: Color = 0xF2A65A;
pub const OK: Color = 0x6CCB8B;

pub struct Console {
    fb: FramebufferInfo,
    x: usize,
    y: usize,
    margin: usize,
    scale: usize,
    color: Color,
    scroll_top: usize,
}

impl Console {
    pub fn new(fb: FramebufferInfo) -> Self {
        Console { fb, x: 48, y: 48, margin: 48, scale: 2, color: TEXT, scroll_top: 48 }
    }

    pub fn set_style(&mut self, scale: usize, color: Color) {
        self.scale = scale;
        self.color = color;
    }

    fn native(&self, color: Color) -> u32 {
        if self.fb.bgr {
            color
        } else {
            ((color & 0xFF) << 16) | (color & 0xFF00) | ((color >> 16) & 0xFF)
        }
    }

    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Color) {
        let value = self.native(color);
        let x_end = (x + w).min(self.fb.width);
        let y_end = (y + h).min(self.fb.height);
        for row in y..y_end {
            for col in x..x_end {
                // Запись за пределы буфера исключена проверками выше.
                unsafe { self.fb.base.add(row * self.fb.stride + col).write_volatile(value) };
            }
        }
    }

    pub fn clear(&mut self, color: Color) {
        self.fill_rect(0, 0, self.fb.width, self.fb.height, color);
        self.x = self.margin;
        self.y = self.margin;
    }

    fn line_height(&self) -> usize {
        (GLYPH_HEIGHT + 4) * self.scale
    }

    fn newline(&mut self) {
        self.x = self.margin;
        self.y += self.line_height();
        self.scroll_if_needed();
    }

    /// Если следующая строка не помещается, сдвинуть область журнала вверх.
    /// Заголовок над журналом остаётся на месте.
    fn scroll_if_needed(&mut self) {
        let line = self.line_height();
        let bottom = self.fb.height.saturating_sub(self.margin);
        while self.y + line > bottom && self.y >= self.scroll_top + line {
            for row in self.scroll_top..bottom - line {
                // Строки не пересекаются: источник ниже приёмника на высоту строки.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        self.fb.base.add((row + line) * self.fb.stride),
                        self.fb.base.add(row * self.fb.stride),
                        self.fb.width,
                    );
                }
            }
            self.fill_rect(0, bottom - line, self.fb.width, line, BACKGROUND);
            self.y -= line;
        }
    }

    /// Закрепить всё, что выше курсора: прокручиваться будет только область ниже.
    pub fn pin_header(&mut self) {
        self.scroll_top = self.y;
    }

    /// Сдвинуть курсор вниз на заданное число пикселей.
    pub fn skip(&mut self, pixels: usize) {
        self.y += pixels;
        self.scroll_if_needed();
    }

    fn put_char(&mut self, c: char) {
        if c == '\n' {
            self.newline();
            return;
        }
        let advance = (GLYPH_WIDTH + 1) * self.scale;
        if self.x + advance > self.fb.width.saturating_sub(self.margin) {
            self.newline();
        }
        if self.y + self.line_height() > self.fb.height {
            return;
        }
        let rows = glyph(c);
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..GLYPH_WIDTH {
                if bits & (1 << (GLYPH_WIDTH - 1 - col)) != 0 {
                    self.fill_rect(
                        self.x + col * self.scale,
                        self.y + row * self.scale,
                        self.scale,
                        self.scale,
                        self.color,
                    );
                }
            }
        }
        self.x += advance;
    }
}

impl fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            self.put_char(c);
        }
        Ok(())
    }
}
