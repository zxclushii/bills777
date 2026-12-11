//! Текст: шрифты, форматы и кэш разметки DirectWrite, как в shenlou. Разметка не зависит
//! от видеокарты и переживает потерю устройства.
//!
//! Строка ложится как строчный блок CSS макета: высота строки L, базовая линия — на половине
//! «лишней» высоты над ascent + descent шрифта плюс ascent. Так DirectWrite ставит текст
//! туда же, куда браузер в `design/strip.html`.

use std::collections::HashMap;

use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
    IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::core::{BOOL, HSTRING};

use super::super::{fonts, log};
use crate::core::layout::Style;
use crate::core::lru::TextLru;

/// «Без ограничения по ширине» для разметки текста: DirectWrite требует конечное число.
const UNBOUNDED: f32 = 100_000.0;
/// Разметок в кэше: строк на полоске меньше сотни, со знаками цифр — пара сотен.
const LAYOUT_CACHE: usize = 512;

/// Шрифты: системный Arial и вшитый IBM Plex Mono.
struct Fonts {
    text: HSTRING,
    locale: HSTRING,
    system: Option<IDWriteFontCollection>,
    /// Вшитый шрифт; `None` — не загрузился, тогда его заменяет системный Consolas.
    embedded: Option<IDWriteFontCollection>,
}

/// Чем рисовать текст: семейство и где его искать (`None` — среди системных).
struct Face<'a> {
    family: HSTRING,
    collection: Option<&'a IDWriteFontCollection>,
}

impl Fonts {
    fn resolve(dwrite: &IDWriteFactory) -> Self {
        let embedded = match fonts::load(dwrite) {
            Ok(collection) => Some(collection),
            Err(error) => {
                log::error(
                    "IBM Plex Mono did not load, Consolas is used",
                    format!("{error:#}"),
                );
                None
            }
        };
        let mut system = None;
        // SAFETY: указатель — на локальную переменную. Если список шрифтов получить не удалось,
        // ниже берутся имена по умолчанию — DirectWrite сам подставит замену.
        let _ = unsafe { dwrite.GetSystemFontCollection(&mut system, false) };

        let installed = |name: &str| -> bool {
            let Some(collection) = &system else {
                return false;
            };
            let (mut index, mut exists) = (0u32, BOOL(0));
            // SAFETY: указатели — на локальные переменные.
            unsafe { collection.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists) }
                .is_ok()
                && exists.as_bool()
        };
        let text = HSTRING::from(if installed("Arial") {
            "Arial"
        } else {
            "Segoe UI"
        });

        let mut locale = [0u16; 85];
        // SAFETY: буфер положенной системой длины (LOCALE_NAME_MAX_LENGTH).
        let length = unsafe { GetUserDefaultLocaleName(&mut locale) };
        let locale = if length > 1 {
            HSTRING::from_wide(&locale[..length as usize - 1])
        } else {
            HSTRING::from("en-us")
        };

        Self {
            text,
            locale,
            system,
            embedded,
        }
    }

    fn face(&self, mono: bool) -> Face<'_> {
        if !mono {
            return Face {
                family: self.text.clone(),
                collection: None,
            };
        }
        match &self.embedded {
            Some(collection) => Face {
                family: HSTRING::from(fonts::MONO),
                collection: Some(collection),
            },
            None => Face {
                family: HSTRING::from("Consolas"),
                collection: None,
            },
        }
    }

    /// Размеры шрифта в его единицах: на em, ascent, descent.
    fn metrics(&self, face: &Face) -> Option<DWRITE_FONT_METRICS> {
        let collection = face.collection.or(self.system.as_ref())?;
        let (mut index, mut exists) = (0u32, BOOL(0));
        let mut metrics = DWRITE_FONT_METRICS::default();
        // SAFETY: указатели — на локальные переменные; интерфейсы освобождаются сами.
        unsafe {
            collection
                .FindFamilyName(&face.family, &mut index, &mut exists)
                .ok()?;
            if !exists.as_bool() {
                return None;
            }
            let font = collection
                .GetFontFamily(index)
                .ok()?
                .GetFirstMatchingFont(
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                )
                .ok()?;
            font.GetMetrics(&mut metrics);
        }
        (metrics.designUnitsPerEm > 0).then_some(metrics)
    }
}

/// Базовая линия от верха строки, как у строчного блока CSS: половина разницы между высотой
/// строки и ascent + descent, плюс ascent. Шрифт не нашёлся — привычные 80 % высоты строки.
fn baseline(style: Style, metrics: Option<&DWRITE_FONT_METRICS>) -> f32 {
    let line = style.line_height();
    let Some(metrics) = metrics else {
        return line * 0.8;
    };
    let em = f32::from(metrics.designUnitsPerEm);
    let ascent = f32::from(metrics.ascent) * style.size() / em;
    let descent = f32::from(metrics.descent) * style.size() / em;
    (line - ascent - descent) / 2.0 + ascent
}

/// Форматы и разметка текста.
pub(super) struct Text {
    dwrite: IDWriteFactory,
    fonts: Fonts,
    formats: HashMap<Style, IDWriteTextFormat>,
    layouts: TextLru<Style, IDWriteTextLayout>,
    /// Последняя ошибка, уже попавшая в журнал (чтобы не писать её каждый кадр).
    reported: Option<i32>,
}

impl Text {
    pub fn new(dwrite: IDWriteFactory) -> Self {
        let fonts = Fonts::resolve(&dwrite);
        Self {
            dwrite,
            fonts,
            formats: HashMap::new(),
            layouts: TextLru::new(LAYOUT_CACHE),
            reported: None,
        }
    }

    /// Масштаб сменился: разметка начинается заново.
    pub fn clear(&mut self) {
        self.layouts.clear();
    }

    /// Разметка строки: из кэша, а нет — новая. Её левый верхний угол — верх строчного блока.
    pub fn layout(&mut self, text: &str, style: Style) -> Option<IDWriteTextLayout> {
        if let Some(layout) = self.layouts.get(style, text) {
            return Some(layout.clone());
        }
        let format = self.format(style)?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: срез живёт дольше вызова.
        let layout = match unsafe {
            self.dwrite
                .CreateTextLayout(&wide, &format, UNBOUNDED, UNBOUNDED)
        } {
            Ok(layout) => layout,
            Err(error) => {
                self.report("text layout", &error);
                return None;
            }
        };
        self.layouts.insert(style, text, layout.clone());
        Some(layout)
    }

    fn format(&mut self, style: Style) -> Option<IDWriteTextFormat> {
        if let Some(format) = self.formats.get(&style) {
            return Some(format.clone());
        }
        match self.create_format(style) {
            Ok(format) => {
                self.formats.insert(style, format.clone());
                Some(format)
            }
            Err(error) => {
                self.report("text format", &error);
                None
            }
        }
    }

    fn create_format(&self, style: Style) -> windows::core::Result<IDWriteTextFormat> {
        let face = self.fonts.face(style.mono());
        let metrics = self.fonts.metrics(&face);
        // SAFETY: строки и структуры живут дольше вызовов.
        unsafe {
            // Полужирного в макете нет: иерархию держат размер и цвет.
            let format = self.dwrite.CreateTextFormat(
                &face.family,
                face.collection,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                style.size(),
                &self.fonts.locale,
            )?;
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            format.SetLineSpacing(
                DWRITE_LINE_SPACING_METHOD_UNIFORM,
                style.line_height(),
                baseline(style, metrics.as_ref()),
            )?;
            Ok(format)
        }
    }

    /// Пишет ошибку текста в журнал, но не чаще одного раза подряд: кадров много.
    fn report(&mut self, action: &str, error: &windows::core::Error) {
        let code = error.code().0;
        if self.reported != Some(code) {
            self.reported = Some(code);
            log::error(&format!("Drawing text, {action}"), error);
        }
    }
}

/// Ширина разметки одного знака (с пробелом — тоже).
pub(super) fn advance(layout: &IDWriteTextLayout) -> f32 {
    let mut metrics = DWRITE_TEXT_METRICS::default();
    // SAFETY: указатель — на локальную структуру.
    match unsafe { layout.GetMetrics(&mut metrics) } {
        Ok(()) => metrics.widthIncludingTrailingWhitespace,
        Err(_) => 0.0,
    }
}
