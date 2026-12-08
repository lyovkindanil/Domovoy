//! Текст сглаженными шрифтами.
//!
//! Символы нарисованы заранее (скрипт `tools/fonts/make.py`): в файле шрифта
//! для каждого символа лежит его изображение, где у каждой точки своя
//! плотность. При выводе точки смешиваются с тем, что уже нарисовано.

use crate::draw::Surface;

/// Шрифт интерфейса, обычный и полужирный.
pub static UI: Font = Font::new(include_bytes!("../../assets/fonts/inter-14.dfnt"));
pub static UI_BOLD: Font = Font::new(include_bytes!("../../assets/fonts/inter-semibold-14.dfnt"));
/// Крупный шрифт заголовков.
pub static HEADING: Font = Font::new(include_bytes!("../../assets/fonts/inter-bold-28.dfnt"));
/// Шрифт терминала: все символы одной ширины.
pub static MONO: Font = Font::new(include_bytes!("../../assets/fonts/mono-15.dfnt"));

const HEADER: usize = 14;
const ENTRY: usize = 16;

pub struct Font {
    data: &'static [u8],
}

struct Glyph {
    /// Шаг до следующего символа в 1/64 точки.
    advance: i32,
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    pixels: usize,
}

impl Font {
    pub const fn new(data: &'static [u8]) -> Self {
        Font { data }
    }

    fn number(&self, at: usize) -> usize {
        self.data[at] as usize | (self.data[at + 1] as usize) << 8
    }

    /// Расстояние от верха строки до базовой линии.
    pub fn ascent(&self) -> i32 {
        self.number(6) as i16 as i32
    }

    /// Высота строки текста вместе с промежутком между строками.
    pub fn line_height(&self) -> i32 {
        self.number(10) as i32
    }

    fn glyph(&self, symbol: char) -> Option<Glyph> {
        let (count, wanted) = (self.number(12), symbol as u32);
        let code = |index: usize| {
            let at = HEADER + index * ENTRY;
            self.number(at) as u32 | (self.number(at + 2) as u32) << 16
        };
        // Таблица отсортирована по коду символа.
        let (mut low, mut high) = (0, count);
        while low < high {
            let middle = (low + high) / 2;
            if code(middle) < wanted {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        if low >= count || code(low) != wanted {
            return None;
        }
        let at = HEADER + low * ENTRY;
        Some(Glyph {
            advance: self.number(at + 4) as i32,
            left: self.data[at + 6] as i8 as i32,
            top: self.data[at + 7] as i8 as i32,
            width: self.data[at + 8] as usize,
            height: self.data[at + 9] as usize,
            pixels: HEADER + count * ENTRY + (self.number(at + 10) | self.number(at + 12) << 16),
        })
    }

    /// Ширина строки в точках.
    pub fn width(&self, text: &str) -> i32 {
        let total: i32 = text.chars().filter_map(|symbol| self.glyph(symbol)).map(|glyph| glyph.advance).sum();
        (total + 63) / 64
    }

    /// Написать строку. (x, y) — левый верхний угол строки. Возвращает место,
    /// где строка закончилась.
    pub fn draw(&self, surface: &Surface, x: i32, y: i32, color: u32, text: &str) -> i32 {
        self.draw_symbols(surface, x, y, color, text.chars())
    }

    /// То же для готового ряда символов.
    pub fn draw_chars(&self, surface: &Surface, x: i32, y: i32, color: u32, text: &[char]) -> i32 {
        self.draw_symbols(surface, x, y, color, text.iter().copied())
    }

    /// То же для байтов ASCII.
    pub fn draw_bytes(&self, surface: &Surface, x: i32, y: i32, color: u32, text: &[u8]) -> i32 {
        self.draw_symbols(surface, x, y, color, text.iter().map(|&byte| byte as char))
    }

    fn draw_symbols(&self, surface: &Surface, x: i32, y: i32, color: u32, text: impl Iterator<Item = char>) -> i32 {
        let baseline = y + self.ascent();
        let mut pen = x * 64;
        for symbol in text {
            let Some(glyph) = self.glyph(symbol).or_else(|| self.glyph('?')) else { continue };
            let (left, top) = ((pen + 32) / 64 + glyph.left, baseline - glyph.top);
            pen += glyph.advance;
            let visible = left < surface.clip.x + surface.clip.width && left + glyph.width as i32 > surface.clip.x;
            if !visible {
                continue;
            }
            for row in 0..glyph.height {
                let line = &self.data[glyph.pixels + row * glyph.width..][..glyph.width];
                for (column, &alpha) in line.iter().enumerate() {
                    surface.blend(left + column as i32, top + row as i32, color, alpha as u32);
                }
            }
        }
        (pen + 63) / 64
    }
}
