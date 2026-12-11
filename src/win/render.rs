//! Полоска на кадре: плашки, строки, звёзды и лента — по раскладке `core::layout` и виду
//! `core::view`. Края плашек и баров стоят на целых пикселях: на любом масштабе они чёткие.

use super::painter::Painter;
use crate::core::geometry::{Color, Rect};
use crate::core::interval::Interval;
use crate::core::layout::{self, Style};
use crate::core::view::{Band, BarTone, Plate, VerdictTone, View};

/// Прозрачность приглушённого, когда нет связи (`.dim` макета).
const DIM_OPACITY: f32 = 0.4;

/// Что под третьей строкой плашки.
#[derive(Clone, Copy)]
enum Third {
    /// Строка OI под ценой: Plex Mono 11.
    Sub,
    /// Слово, со звездой — если отмечено.
    Word,
}

/// Фон плашки вердикта: светлый у текущей свечи, серый у прошлой, тёмный без данных.
pub fn verdict_background(tone: VerdictTone) -> Color {
    match tone {
        VerdictTone::Current => Color::PRIMARY,
        VerdictTone::Past => Color::SECONDARY,
        VerdictTone::Muted => Color::PLATE_EDGE,
    }
}

fn verdict_ink(tone: VerdictTone) -> Color {
    match tone {
        VerdictTone::Current | VerdictTone::Past => Color::INK,
        VerdictTone::Muted => Color::TEXT,
    }
}

/// Кадр полоски целиком. `verdict_background` — фон вердикта сейчас (он меняется плавно);
/// `keyline` — кромку рисует сама полоска (Windows 10, где её не рисует система).
pub fn draw(painter: &mut Painter, view: &View, verdict_background: Color, keyline: bool) {
    let scale = painter.scale();
    if keyline {
        let (width, height) = layout::size_px(scale);
        let whole = Rect::new(0.0, 0.0, width as f32 / scale, height as f32 / scale);
        frame(painter, whole, Color::KEYLINE, scale);
    }
    verdict(painter, view, verdict_background, scale);
    tabs(painter, view.interval, scale);
    if view.dim {
        painter.push_opacity(DIM_OPACITY);
    }
    plate(painter, layout::XAU, &view.xau, Third::Sub, scale);
    plate(painter, layout::DELTA, &view.delta, Third::Word, scale);
    plate(painter, layout::PREMIUM, &view.premium, Third::Word, scale);
    plate(painter, layout::COMEX, &view.comex, Third::Word, scale);
    band(painter, &view.band, scale);
    total(painter, &view.total, scale);
    if view.dim {
        painter.pop_opacity();
    }
}

fn verdict(painter: &mut Painter, view: &View, background: Color, scale: f32) {
    let back = layout::snap(layout::VERDICT, scale);
    painter.fill(back, background);
    painter.push_clip(back);
    let x = layout::VERDICT.x + layout::VERDICT_PAD_X;
    let has_why = !view.verdict.why.is_empty();
    let (top, why_top) = layout::verdict_tops(has_why);
    painter.text(
        &view.verdict.text,
        x,
        top,
        Style::Verdict,
        verdict_ink(view.verdict.tone),
    );
    if has_why {
        painter.text(&view.verdict.why, x, why_top, Style::Why, Color::SECONDARY);
    }
    painter.pop_clip();
}

fn plate(painter: &mut Painter, rect: Rect, plate: &Plate, third: Third, scale: f32) {
    let back = layout::snap(rect, scale);
    painter.fill(back, Color::PLATE);
    painter.push_clip(back);
    let x = rect.x + layout::PAD_X;
    painter.text(
        &plate.caption,
        x,
        rect.y + layout::CAPTION_TOP,
        Style::Caption,
        Color::SECONDARY,
    );
    let number = if plate.waiting {
        Color::SECONDARY
    } else {
        Color::PRIMARY
    };
    painter.text(
        &plate.number,
        x,
        rect.y + layout::NUMBER_TOP,
        Style::Number,
        number,
    );
    let top = rect.y + layout::THIRD_TOP;
    match third {
        Third::Sub => painter.text(&plate.note, x, top, Style::Sub, Color::TEXT),
        Third::Word if plate.marked => {
            // Звезда 12 по центру строки 14, слово — через 4 после неё.
            painter.star(
                x + layout::STAR_SIZE / 2.0,
                top + Style::Word.line_height() / 2.0,
                layout::STAR_SIZE,
                Color::PRIMARY,
            );
            painter.text(
                &plate.note,
                x + layout::STAR_SIZE + layout::STAR_GAP,
                top,
                Style::Word,
                Color::PRIMARY,
            );
        }
        Third::Word => painter.text(&plate.note, x, top, Style::Word, Color::SECONDARY),
    }
    painter.pop_clip();
}

fn tabs(painter: &mut Painter, selected: Interval, scale: f32) {
    painter.fill(layout::snap(layout::TABS, scale), Color::PLATE);
    for interval in Interval::ALL {
        let rect = layout::tab(interval);
        let on = interval == selected;
        if on {
            painter.fill(layout::snap(rect, scale), Color::PLATE_EDGE);
        }
        painter.text(
            interval.label(),
            rect.x + layout::TAB_PAD.0,
            rect.y + layout::TAB_PAD.1,
            Style::Tab,
            if on { Color::PRIMARY } else { Color::SECONDARY },
        );
    }
}

fn band(painter: &mut Painter, band: &Band, scale: f32) {
    painter.fill(layout::snap(layout::BAND, scale), Color::PLATE);
    let count = band.slots.len();
    if count > 0 {
        // Текущая свеча — последний слот; прошлая под курсором — свой цвет.
        painter.fill(
            layout::snap(layout::slot(count - 1, count), scale),
            Color::PLATE_RAISED,
        );
        if let Some(index) = band.hovered {
            painter.fill(
                layout::snap(layout::slot(index, count), scale),
                Color::PLATE_EDGE,
            );
        }
    }
    // Нулевая линия — поверх подсветки; бары к ней не прилегают, так что она их не режет.
    painter.fill(layout::snap(layout::ZERO_LINE, scale), Color::PLATE_EDGE);
    for (index, bar) in band.slots.iter().enumerate() {
        let Some(bar) = bar else {
            continue;
        };
        let hollow = bar.tone == BarTone::Flat;
        let rect = layout::snap(
            layout::bar(index, count, f32::from(bar.height), bar.up, hollow),
            scale,
        );
        match bar.tone {
            BarTone::Rise => painter.fill(rect, Color::PRIMARY),
            BarTone::Fall => painter.fill(rect, Color::FALL),
            BarTone::Flat => frame(painter, rect, Color::SECONDARY, scale),
        }
    }
}

fn total(painter: &mut Painter, total: &[String; 2], scale: f32) {
    let back = layout::snap(layout::TOTAL, scale);
    painter.fill(back, Color::PLATE);
    painter.push_clip(back);
    painter.text(
        &total[0],
        layout::TOTAL_TEXT_X,
        layout::TOTAL_TOPS[0],
        Style::Sub,
        Color::TEXT,
    );
    painter.text(
        &total[1],
        layout::TOTAL_TEXT_X,
        layout::TOTAL_TOPS[1],
        Style::Sub,
        Color::SECONDARY,
    );
    painter.pop_clip();
}

/// Рамка 1 пункт внутри `rect` — целым числом пикселей, как браузер рисует `border: 1px`:
/// на масштабе 150 % это 1 пиксель, а не размытые полтора.
fn frame(painter: &mut Painter, rect: Rect, color: Color, scale: f32) {
    let width = scale.floor().max(1.0) / scale;
    if rect.w <= 2.0 * width || rect.h <= 2.0 * width {
        painter.fill(rect, color);
        return;
    }
    let inner = rect.h - 2.0 * width;
    painter.fill(Rect::new(rect.x, rect.y, rect.w, width), color);
    painter.fill(
        Rect::new(rect.x, rect.bottom() - width, rect.w, width),
        color,
    );
    painter.fill(Rect::new(rect.x, rect.y + width, width, inner), color);
    painter.fill(
        Rect::new(rect.right() - width, rect.y + width, width, inner),
        color,
    );
}
