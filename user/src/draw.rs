//! Рисование в участок памяти: прямоугольники, текст и копирование одной
//! поверхности в другую. Этим пользуются и служба экрана, и программы,
//! которые рисуют содержимое своих окон.

/// Углы прямоугольника, которые нужно скруглить.
pub mod corner {
    pub const TOP: u8 = 1;
    pub const BOTTOM: u8 = 2;
    pub const ALL: u8 = TOP | BOTTOM;
}

/// Смешать два цвета: `alpha` от 0 (остаётся `under`) до 255 (целиком `over`).
pub fn mix(under: u32, over: u32, alpha: u32) -> u32 {
    let channel = |shift: u32| {
        let (from, to) = (under >> shift & 0xFF, over >> shift & 0xFF);
        (from * (255 - alpha) + to * alpha + 127) / 255 << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// Какая доля точки (0–255) попадает внутрь скруглённого угла. Точка задана
/// относительно угла прямоугольника; центр дуги в точке (radius, radius).
fn coverage(radius: i32, x: i32, y: i32) -> u32 {
    let (center, limit) = (radius * 8, radius * radius * 64);
    let mut inside = 0;
    for sample_y in 0..4 {
        for sample_x in 0..4 {
            let (dx, dy) = (x * 8 + 1 + sample_x * 2 - center, y * 8 + 1 + sample_y * 2 - center);
            inside += (dx * dx + dy * dy <= limit) as u32;
        }
    }
    inside * 255 / 16
}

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

    /// Закрасить одну точку полупрозрачным цветом.
    pub fn blend(&self, x: i32, y: i32, color: u32, alpha: u32) {
        if alpha == 0 || !self.clip.contains(x, y) {
            return;
        }
        let pixel = unsafe { &mut *self.pixels.add(y as usize * self.width + x as usize) };
        *pixel = if alpha >= 255 { color } else { mix(*pixel, color, alpha) };
    }

    /// Закрасить прямоугольник полупрозрачным цветом.
    pub fn blend_fill(&self, x: i32, y: i32, width: i32, height: i32, color: u32, alpha: u32) {
        let area = Rect::new(x, y, width, height).intersect(self.clip);
        for row in area.y..area.y + area.height.max(0) {
            for column in area.x..area.x + area.width.max(0) {
                let pixel = unsafe { &mut *self.pixels.add(row as usize * self.width + column as usize) };
                *pixel = mix(*pixel, color, alpha);
            }
        }
    }

    /// Закрасить прямоугольник со скруглёнными углами (со сглаживанием).
    pub fn round_fill(&self, x: i32, y: i32, width: i32, height: i32, radius: i32, corners: u8, color: u32) {
        self.rounded(Rect::new(x, y, width, height), radius, corners, None, color);
    }

    /// Скопировать другую поверхность, скруглив её углы.
    pub fn blit_rounded(&self, x: i32, y: i32, source: &Surface, radius: i32, corners: u8) {
        self.rounded(Rect::new(x, y, source.width as i32, source.height as i32), radius, corners, Some(source), 0);
    }

    fn rounded(&self, place: Rect, radius: i32, corners: u8, source: Option<&Surface>, color: u32) {
        let area = place.intersect(self.clip);
        if area.is_empty() {
            return;
        }
        let radius = radius.min(place.width / 2).min(place.height / 2).max(0);
        for row in area.y..area.y + area.height {
            let (from_top, from_bottom) = (row - place.y, place.y + place.height - 1 - row);
            // Строка внутри скруглённого угла: края рисуются по точкам.
            let depth = if from_top < radius && corners & corner::TOP != 0 {
                Some(from_top)
            } else if from_bottom < radius && corners & corner::BOTTOM != 0 {
                Some(from_bottom)
            } else {
                None
            };
            let inset = if depth.is_some() { radius } else { 0 };
            let pixel = |column: i32| match source {
                Some(source) => unsafe {
                    source.pixels.add((row - place.y) as usize * source.width + (column - place.x) as usize).read()
                },
                None => color,
            };
            let span = Rect::new(place.x + inset, row, place.width - 2 * inset, 1).intersect(area);
            if !span.is_empty() {
                let start = unsafe { self.pixels.add(row as usize * self.width + span.x as usize) };
                match source {
                    Some(source) => unsafe {
                        let from = source.pixels.add((row - place.y) as usize * source.width + (span.x - place.x) as usize);
                        core::ptr::copy_nonoverlapping(from, start, span.width as usize);
                    },
                    None => unsafe { core::slice::from_raw_parts_mut(start, span.width as usize).fill(color) },
                }
            }
            if let Some(depth) = depth {
                for step in 0..radius {
                    let alpha = coverage(radius, step, depth);
                    let (left, right) = (place.x + step, place.x + place.width - 1 - step);
                    self.blend(left, row, pixel(left), alpha);
                    self.blend(right, row, pixel(right), alpha);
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
