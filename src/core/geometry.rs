//! Простые величины, общие для логики и отрисовки: прямоугольник, цвет, картинка.

/// Прямоугольник: левый верхний угол и размер.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// Цвет с долями 0..1; альфа не предумножена.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    // Палитра макета `design/strip.html`: матовые плашки на почти чёрном и тёплый белый.
    /// Фон полоски (`--plate-0`) и текст на светлой плашке вердикта.
    pub const INK: Self = Self::rgb(0x0a, 0x0a, 0x0a);
    /// Плашка (`--plate-1`).
    pub const PLATE: Self = Self::rgb(0x14, 0x14, 0x14);
    /// Слот текущей свечи в полосе (`--plate-2`).
    pub const PLATE_RAISED: Self = Self::rgb(0x1f, 0x1f, 0x1f);
    /// Нулевая линия, слот под курсором, выбранный переключатель, вердикт без данных (`--plate-3`).
    pub const PLATE_EDGE: Self = Self::rgb(0x29, 0x29, 0x29);
    /// Числа, рост цены, вердикт текущей свечи (`--white`).
    pub const PRIMARY: Self = Self::rgb(0xe8, 0xe6, 0xe1);
    /// Строка OI и итог (`--text`).
    pub const TEXT: Self = Self::rgb(0xb7, 0xb6, 0xb2);
    /// Подписи, слова без отметки, вердикт прошлой свечи (`--grey`).
    pub const SECONDARY: Self = Self::rgb(0x84, 0x83, 0x7f);
    /// Бар падения цены (`--bar-fall`).
    pub const FALL: Self = Self::rgb(0x6b, 0x6a, 0x66);
    /// Кромка полоски (`--keyline`).
    pub const KEYLINE: Self = Self::rgb(0x36, 0x36, 0x36);

    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Цвет из байтов #RRGGBB.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
    }

    /// Каналы байтами 0..255 (прозрачность не учитывается).
    pub fn to_rgb8(self) -> (u8, u8, u8) {
        let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
        (byte(self.r), byte(self.g), byte(self.b))
    }
}

/// Картинка в памяти: строки сверху вниз, по 4 байта на точку (B, G, R, A), альфа предумножена.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_excludes_right_and_bottom_edges() {
        let rect = Rect::new(10.0, 20.0, 30.0, 40.0);
        assert!(rect.contains(10.0, 20.0));
        assert!(rect.contains(39.9, 59.9));
        assert!(!rect.contains(40.0, 30.0));
        assert!(!rect.contains(20.0, 60.0));
        assert!(!rect.contains(9.9, 30.0));
    }

    #[test]
    fn palette_matches_the_mockup() {
        assert_eq!(Color::INK.to_rgb8(), (0x0a, 0x0a, 0x0a));
        assert_eq!(Color::PRIMARY.to_rgb8(), (0xe8, 0xe6, 0xe1));
        assert_eq!(Color::FALL.to_rgb8(), (0x6b, 0x6a, 0x66));
        assert_eq!(Color::KEYLINE.to_rgb8(), (0x36, 0x36, 0x36));
        assert_eq!(Color::new(2.0, -1.0, 0.5, 1.0).to_rgb8(), (255, 0, 128));
    }
}
