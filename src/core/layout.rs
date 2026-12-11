//! Раскладка полоски в пунктах — по CSS макета `design/strip.html`: кромка 1 и внутренний
//! отступ 2, плашки и ряды через 2, верхний ряд 56, нижний 34, всего 686 × 98.

use super::geometry::Rect;
use super::interval::Interval;

pub const WIDTH: f32 = 686.0;
pub const HEIGHT: f32 = 98.0;

/// Пикселей в пункте при масштабе экрана 100 %: полоска в 1.25 раза крупнее макета
/// (11.12.2026 попросили «чуть больше»), то есть такая, какой прежняя была на экране со 125 %.
pub const ZOOM: f32 = 1.25;

/// Масштаб рисования — пикселей в пункте — на мониторе с этим DPI (96 — экран 100 %;
/// 0 — DPI неизвестен, считаем как 100 %).
pub fn scale_for_dpi(dpi: u32) -> f32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    dpi as f32 / 96.0 * ZOOM
}

/// Размер окна в пикселях при масштабе рисования `scale` (`scale_for_dpi`).
pub fn size_px(scale: f32) -> (i32, i32) {
    (
        (WIDTH * scale).round() as i32,
        (HEIGHT * scale).round() as i32,
    )
}

// Верхний ряд: y 3, высота 56; ширины плашек 152, 116, 132, 146, 126 через 2.
pub const VERDICT: Rect = Rect::new(3.0, 3.0, 152.0, 56.0);
pub const XAU: Rect = Rect::new(157.0, 3.0, 116.0, 56.0);
pub const DELTA: Rect = Rect::new(275.0, 3.0, 132.0, 56.0);
pub const PREMIUM: Rect = Rect::new(409.0, 3.0, 146.0, 56.0);
pub const COMEX: Rect = Rect::new(557.0, 3.0, 126.0, 56.0);
// Нижний ряд: y 61, высота 34. Переключатель — по ширине трёх вкладок (6 + 28.4 + 2 + 35.6 +
// 2 + 28.4 + 6), итог — 120, лента — остальное.
pub const TABS: Rect = Rect::new(3.0, 61.0, 108.4, 34.0);
pub const BAND: Rect = Rect::new(113.4, 61.0, 447.6, 34.0);
pub const TOTAL: Rect = Rect::new(563.0, 61.0, 120.0, 34.0);

/// Текстовые роли полоски: шрифт, кегль и высота строки (ТЗ, раздел 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Style {
    /// Подпись: Arial 11 / 13.
    Caption,
    /// Цифра: Plex Mono 13 / 17.
    Number,
    /// Строка OI под ценой и итог: Plex Mono 11 / 13.
    Sub,
    /// Слово: Arial 12 / 14.
    Word,
    /// Вердикт: Arial 13 / 16.
    Verdict,
    /// Строка под вердиктом: Arial 11 / 13.
    Why,
    /// Вкладка переключателя: Plex Mono 12 / 16.
    Tab,
}

impl Style {
    pub const fn mono(self) -> bool {
        matches!(self, Self::Number | Self::Sub | Self::Tab)
    }

    pub const fn size(self) -> f32 {
        match self {
            Self::Caption | Self::Sub | Self::Why => 11.0,
            Self::Word | Self::Tab => 12.0,
            Self::Number | Self::Verdict => 13.0,
        }
    }

    pub const fn line_height(self) -> f32 {
        match self {
            Self::Caption | Self::Sub | Self::Why => 13.0,
            Self::Word => 14.0,
            Self::Number => 17.0,
            Self::Verdict | Self::Tab => 16.0,
        }
    }
}

/// Отступ текста плашки слева.
pub const PAD_X: f32 = 8.0;
/// Верх строк плашки от её верха: подпись, цифра (через 1 после 13), третья строка.
pub const CAPTION_TOP: f32 = 5.0;
pub const NUMBER_TOP: f32 = 19.0;
pub const THIRD_TOP: f32 = 37.0;
/// Звезда перед отмеченным словом: 12 пунктов по центру строки 14, слово после неё через 4.
pub const STAR_SIZE: f32 = 12.0;
pub const STAR_GAP: f32 = 4.0;

/// Отступ вердикта слева.
pub const VERDICT_PAD_X: f32 = 12.0;

/// Верх строки вердикта и строки под ней. Обе вместе (16, зазор 1, 13) стоят по центру плашки;
/// без второй строки по центру стоит 16 и зазор 1 — как пустой второй элемент в макете.
pub fn verdict_tops(has_why: bool) -> (f32, f32) {
    let why = if has_why {
        Style::Why.line_height()
    } else {
        0.0
    };
    let block = Style::Verdict.line_height() + 1.0 + why;
    let top = VERDICT.y + (VERDICT.h - block) / 2.0;
    (top, top + Style::Verdict.line_height() + 1.0)
}

/// Ширина знака Plex Mono — 0.6 em (600 из 1000 единиц у всех знаков).
const MONO_ADVANCE: f32 = 0.6;
/// Отступы вкладки и плашки переключателя.
pub const TAB_PAD: (f32, f32) = (7.0, 2.0);
const TABS_PAD_X: f32 = 6.0;

/// Вкладка переключателя: текст и отступы 2 × 7, по центру плашки по высоте.
pub fn tab(interval: Interval) -> Rect {
    let width = |interval: Interval| {
        interval.label().chars().count() as f32 * Style::Tab.size() * MONO_ADVANCE + 2.0 * TAB_PAD.0
    };
    let height = Style::Tab.line_height() + 2.0 * TAB_PAD.1;
    let y = TABS.y + (TABS.h - height) / 2.0;
    let mut x = TABS.x + TABS_PAD_X;
    for other in Interval::ALL {
        if other == interval {
            break;
        }
        x += width(other) + 2.0;
    }
    Rect::new(x, y, width(interval), height)
}

/// Область баров: лента без отступов 6 слева и справа.
pub const BARS: Rect = Rect::new(119.4, 61.0, 435.6, 34.0);
/// Нулевая линия посередине высоты, поверх подсветки слотов.
pub const ZERO_LINE: Rect = Rect::new(119.4, 78.0, 435.6, 1.0);
/// Самый широкий бар.
const BAR_MAX_WIDTH: f32 = 9.0;

/// Слот `index` из `count` равных.
pub fn slot(index: usize, count: usize) -> Rect {
    let width = BARS.w / count.max(1) as f32;
    Rect::new(BARS.x + index as f32 * width, BARS.y, width, BARS.h)
}

/// Бар в слоте: 60 % слота, не шире 9, по центру; вверх — до нулевой линии, вниз — от пункта
/// под ней. Пустой бар с рамкой не ниже 2: рамка 1 сверху и снизу.
pub fn bar(index: usize, count: usize, height: f32, up: bool, hollow: bool) -> Rect {
    let slot = slot(index, count);
    let width = (slot.w * 0.6).min(BAR_MAX_WIDTH);
    let height = if hollow { height.max(2.0) } else { height };
    let x = slot.x + (slot.w - width) / 2.0;
    let y = if up {
        ZERO_LINE.y - height
    } else {
        ZERO_LINE.bottom()
    };
    Rect::new(x, y, width, height)
}

/// Итог: текст в 8 от края, две строки по 13 через 1 по центру плашки.
pub const TOTAL_TEXT_X: f32 = TOTAL.x + PAD_X;
pub const TOTAL_TOPS: [f32; 2] = [TOTAL.y + 3.5, TOTAL.y + 17.5];

/// Что под курсором.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Вкладка переключателя: клик меняет окно, таскать за неё нельзя.
    Tab(Interval),
    /// Слот ленты из `count`: наведение показывает его свечу.
    Slot(usize),
    /// Остальное — таскать.
    Drag,
}

/// Зона под точкой (пункты от левого верхнего угла окна); в ленте `count` слотов.
pub fn hit(x: f32, y: f32, count: usize) -> Zone {
    if let Some(interval) = Interval::ALL
        .into_iter()
        .find(|interval| tab(*interval).contains(x, y))
    {
        return Zone::Tab(interval);
    }
    if count > 0 && BARS.contains(x, y) {
        let index = ((x - BARS.x) / (BARS.w / count as f32)) as usize;
        return Zone::Slot(index.min(count - 1));
    }
    Zone::Drag
}

/// Прямоугольник с краями на целых пикселях при масштабе `scale`, не тоньше пикселя:
/// бары и линии остаются чёткими.
pub fn snap(rect: Rect, scale: f32) -> Rect {
    let left = (rect.x * scale).round();
    let top = (rect.y * scale).round();
    let right = (rect.right() * scale).round().max(left + 1.0);
    let bottom = (rect.bottom() * scale).round().max(top + 1.0);
    Rect::new(
        left / scale,
        top / scale,
        (right - left) / scale,
        (bottom - top) / scale,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn plates_are_two_apart_and_fill_the_strip() {
        let top = [VERDICT, XAU, DELTA, PREMIUM, COMEX];
        let bottom = [TABS, BAND, TOTAL];
        for row in [&top[..], &bottom[..]] {
            assert_eq!(row[0].x, 3.0);
            assert!(close(row[row.len() - 1].right(), WIDTH - 3.0));
            for pair in row.windows(2) {
                assert!(close(pair[1].x - pair[0].right(), 2.0), "{pair:?}");
                assert_eq!(pair[0].y, pair[1].y);
            }
        }
        assert_eq!(VERDICT.bottom() + 2.0, TABS.y);
        assert_eq!(TABS.bottom() + 3.0, HEIGHT);
        // Лента баров — лента без отступов 6, нулевая линия — по её ширине.
        assert!(close(BARS.x, BAND.x + 6.0) && close(BARS.right(), BAND.right() - 6.0));
        assert_eq!((ZERO_LINE.x, ZERO_LINE.w), (BARS.x, BARS.w));
        assert_eq!(size_px(1.0), (686, 98));
        assert_eq!(size_px(1.5), (1029, 147));
    }

    #[test]
    fn the_strip_is_a_quarter_larger_than_the_mockup() {
        assert_eq!(scale_for_dpi(96), 1.25);
        assert_eq!(scale_for_dpi(0), 1.25, "DPI неизвестен — как 100 %");
        assert_eq!(scale_for_dpi(144), 1.875);
        // 857.5 × 122.5 округляется вверх.
        assert_eq!(size_px(scale_for_dpi(96)), (858, 123));
        assert_eq!(size_px(scale_for_dpi(144)), (1286, 184));
        assert_eq!(size_px(scale_for_dpi(192)), (1715, 245));
    }

    #[test]
    fn tabs_match_the_mockup() {
        // «5м» и «1ч»: 2 знака по 7.2 и 14 отступов; «15м»: 3 знака.
        // Плашка: 6 + 28.4 + 2 + 35.6 + 2 + 28.4 + 6.
        let five = tab(Interval::M5);
        let quarter = tab(Interval::M15);
        let hour = tab(Interval::H1);
        assert!(close(five.w, 28.4) && close(quarter.w, 35.6) && close(hour.w, 28.4));
        assert_eq!((five.x, five.y, five.h), (9.0, 68.0, 20.0));
        assert!(close(quarter.x, 39.4) && close(hour.x, 77.0));
        assert!(close(hour.right() + 6.0, TABS.right()));
    }

    #[test]
    fn verdict_lines_are_centred() {
        assert_eq!(verdict_tops(true), (16.0, 33.0));
        assert_eq!(verdict_tops(false).0, 22.5);
    }

    #[test]
    fn bars_sit_off_the_zero_line() {
        // 36 слотов по 12.1: бар 60 % — 7.26; 24 слота по 18.15 — упирается в 9.
        let up = bar(0, 36, 14.0, true, false);
        assert!(close(up.w, 435.6 / 36.0 * 0.6));
        assert_eq!((up.y, up.bottom()), (64.0, 78.0));
        let down = bar(23, 24, 3.0, false, false);
        assert_eq!(down.w, 9.0);
        assert_eq!((down.y, down.h), (79.0, 3.0));
        assert!(close(down.x + down.w / 2.0, BARS.right() - 435.6 / 48.0));
        let hollow = bar(5, 36, 1.0, true, true);
        assert_eq!((hollow.y, hollow.h), (76.0, 2.0));
    }

    #[test]
    fn zones() {
        assert_eq!(hit(10.0, 70.0, 36), Zone::Tab(Interval::M5));
        assert_eq!(hit(50.0, 80.0, 36), Zone::Tab(Interval::M15));
        assert_eq!(hit(90.0, 80.0, 36), Zone::Tab(Interval::H1));
        // Между вкладками и по краям плашки переключателя — таскать.
        assert_eq!(hit(38.4, 80.0, 36), Zone::Drag);
        assert_eq!(hit(76.0, 80.0, 36), Zone::Drag);
        assert_eq!(hit(5.0, 80.0, 36), Zone::Drag);
        assert_eq!(hit(108.0, 80.0, 36), Zone::Drag);
        assert_eq!(hit(119.4, 61.0, 36), Zone::Slot(0));
        assert_eq!(hit(554.9, 94.9, 36), Zone::Slot(35));
        assert_eq!(hit(554.9, 94.9, 24), Zone::Slot(23));
        // Отступы ленты и верхний ряд — таскать.
        assert_eq!(hit(116.0, 80.0, 36), Zone::Drag);
        assert_eq!(hit(300.0, 30.0, 36), Zone::Drag);
        assert_eq!(hit(300.0, 80.0, 0), Zone::Drag);
    }

    #[test]
    fn snapping_keeps_thin_things_visible() {
        // 78 × 1.25 = 97.5 — на целый пиксель 98, толщина ровно пиксель.
        let line = snap(ZERO_LINE, 1.25);
        assert!((line.y * 1.25 - 98.0).abs() < 1e-4);
        assert!((line.h * 1.25 - 1.0).abs() < 1e-4);
        let thin = snap(Rect::new(10.2, 10.2, 0.2, 0.2), 1.0);
        assert_eq!((thin.x, thin.w, thin.h), (10.0, 1.0, 1.0));
    }
}
