//! Отрисовка на видеокарте: Direct2D на устройстве Direct3D 11 и DirectWrite для текста —
//! из shenlou. Полоска маленькая и меняется редко, поэтому кадр рисуется целиком, без слоёв;
//! разметка текста берётся из кэша, блик считается один раз на размер.
//!
//! Координаты везде в пунктах при масштабе 100 %; масштаб экрана задаётся один раз.

mod art;
mod gpu;
mod text;

use std::collections::HashMap;
use std::mem::ManuallyDrop;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1, D2D1CreateFactory, ID2D1Factory1, ID2D1Image, ID2D1Layer,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteTextLayout,
};

use self::art::Sprite;
use self::gpu::{DeviceLost, Gpu, PresentError};
use self::text::{Text, advance};
use super::log;
use crate::core::geometry::{Color, Rect};
use crate::core::layout::{self, Style};

/// Моноширинный текст короче этого рисуется по знакам из кэша: цены и OI меняются каждую
/// секунду, а новые разметки на каждое значение кадру ни к чему.
const MONO_BY_GLYPH: usize = 24;

pub struct Painter {
    d2d: ID2D1Factory1,
    window: HWND,
    /// `None` — видеокарта потеряна, а новое устройство пока не создалось.
    gpu: Option<Gpu>,
    text: Text,
    scale: f32,
    /// Размер кадра в пикселях.
    size: (u32, u32),
    drawing: bool,
    /// Блики на видеокарте: по длине луча в пикселях (биты `f32`).
    sprites: HashMap<u32, Sprite>,
    /// Последняя ошибка отрисовки, уже попавшая в журнал (чтобы не писать её каждый кадр).
    reported: Option<i32>,
    /// Потеря устройства уже записана: при повторах журнал не растёт.
    lost_reported: bool,
}

/// Чем кончилось рисование.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawn {
    Done,
    /// Видеокарта потеряла устройство; оно пересоздано, кадр нужно нарисовать заново.
    Lost,
}

impl Painter {
    /// Рисовальщик окна полоски: видеокарта, а без неё — WARP.
    pub fn for_window(window: HWND, scale: f32) -> Result<Self> {
        // SAFETY: создание фабрик не требует ничего, кроме загруженных системных библиотек.
        let (d2d, dwrite) = unsafe {
            let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .context("could not start Direct2D 1.1")?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .context("could not start DirectWrite")?;
            (d2d, dwrite)
        };
        let size = frame_size(scale);
        let gpu = Gpu::for_window(&d2d, window, size, scale)?;
        Ok(Self {
            d2d,
            window,
            gpu: Some(gpu),
            text: Text::new(dwrite),
            scale,
            size,
            drawing: false,
            sprites: HashMap::new(),
            reported: None,
            lost_reported: false,
        })
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Масштаб экрана изменился: кадр нужен другого размера, разметка и блики — заново.
    pub fn set_scale(&mut self, scale: f32) -> Result<()> {
        if scale == self.scale {
            return Ok(());
        }
        let size = frame_size(scale);
        self.scale = scale;
        self.size = size;
        self.sprites.clear();
        self.text.clear();
        if let Some(gpu) = &mut self.gpu
            && let Err(error) = gpu.resize(size, scale)
        {
            // Цепочка кадров не сменила размер — к следующему кадру устройство создастся
            // заново, уже под новый.
            self.gpu = None;
            return Err(error);
        }
        Ok(())
    }

    /// Начинает кадр: весь кадр заливается `background`. `false` — рисовать некуда.
    pub fn begin_frame(&mut self, background: Color) -> bool {
        if !self.ensure_gpu() {
            return false;
        }
        let Some(gpu) = &self.gpu else {
            return false;
        };
        let Some(target) = gpu.target() else {
            return false;
        };
        // SAFETY: цель — задний буфер этого контекста; парный EndDraw — в `end_frame`.
        unsafe {
            gpu.context.SetTarget(target);
            gpu.context.BeginDraw();
            gpu.context.Clear(Some(&d2d_color(background)));
        }
        self.drawing = true;
        true
    }

    /// Заканчивает кадр и показывает его в окне с ближайшим кадром экрана.
    pub fn end_frame(&mut self) -> Result<Drawn> {
        if !std::mem::replace(&mut self.drawing, false) {
            return Ok(Drawn::Done);
        }
        let Some(gpu) = &self.gpu else {
            return Ok(Drawn::Done);
        };
        // SAFETY: парный вызов к BeginDraw из `begin_frame`. Цель отпускается: буфер цепочки
        // должен быть свободен для смены размера.
        let result = unsafe {
            let result = gpu.context.EndDraw(None, None);
            gpu.context.SetTarget(None::<&ID2D1Image>);
            result
        };
        match result {
            Ok(()) => {}
            Err(error) if error.code() == D2DERR_RECREATE_TARGET => {
                let lost = gpu.lost_reason(error.code());
                self.recover(lost);
                return Ok(Drawn::Lost);
            }
            Err(error) => return Err(error).context("could not finish the frame"),
        }
        match gpu.present() {
            Ok(()) => Ok(Drawn::Done),
            Err(PresentError::Lost(lost)) => {
                self.recover(lost);
                Ok(Drawn::Lost)
            }
            Err(PresentError::Other(error)) => Err(error).context("the frame was not shown"),
        }
    }

    /// Устройство пропало: всё, что жило на видеокарте, создаётся заново. Разметка текста
    /// (DirectWrite) переживает потерю.
    fn recover(&mut self, lost: DeviceLost) {
        if !self.lost_reported {
            self.lost_reported = true;
            log::error(
                "The video card lost the device, everything on it is created again",
                lost.0,
            );
        }
        self.sprites.clear();
        // Старую цепочку кадров отпускаем до создания новой: у окна она может быть только одна.
        self.gpu = None;
        self.ensure_gpu();
    }

    /// Устройство есть или создалось заново. `false` — видеокарта и WARP недоступны.
    fn ensure_gpu(&mut self) -> bool {
        if self.gpu.is_some() {
            return true;
        }
        match Gpu::for_window(&self.d2d, self.window, self.size, self.scale) {
            Ok(gpu) => {
                self.gpu = Some(gpu);
                true
            }
            Err(error) => {
                if self.reported != Some(i32::MIN) {
                    self.reported = Some(i32::MIN);
                    log::error("The drawing device was not created", format!("{error:#}"));
                }
                false
            }
        }
    }

    /// Всё, что рисуется до `pop_opacity`, ложится на кадр одним целым с прозрачностью
    /// `opacity` — как CSS `opacity` у приглушённых плашек.
    pub fn push_opacity(&mut self, opacity: f32) {
        let Some(gpu) = &self.gpu else {
            return;
        };
        let mut parameters = D2D1_LAYER_PARAMETERS1 {
            contentBounds: D2D_RECT_F {
                left: -f32::MAX,
                top: -f32::MAX,
                right: f32::MAX,
                bottom: f32::MAX,
            },
            geometricMask: ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            opacity: opacity.clamp(0.0, 1.0),
            opacityBrush: ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            ..Default::default()
        };
        // Без маски преобразование маски не используется, но должно быть единичным.
        parameters.maskTransform.M11 = 1.0;
        parameters.maskTransform.M22 = 1.0;
        // SAFETY: парный PopLayer — в `pop_opacity`; Direct2D 1.1 сам заводит ресурс слоя.
        unsafe { gpu.context.PushLayer(&parameters, None::<&ID2D1Layer>) };
    }

    pub fn pop_opacity(&mut self) {
        if let Some(gpu) = &self.gpu {
            // SAFETY: парный вызов к PushLayer из `push_opacity`.
            unsafe { gpu.context.PopLayer() };
        }
    }

    /// Прямоугольная обрезка: текст плашки не вылезает на соседнюю.
    pub fn push_clip(&mut self, clip: Rect) {
        if let Some(gpu) = &self.gpu {
            // SAFETY: указатель — на локальное значение.
            unsafe {
                gpu.context
                    .PushAxisAlignedClip(&d2d_rect(clip), D2D1_ANTIALIAS_MODE_ALIASED)
            };
        }
    }

    pub fn pop_clip(&mut self) {
        if let Some(gpu) = &self.gpu {
            // SAFETY: парный вызов к PushAxisAlignedClip из `push_clip`.
            unsafe { gpu.context.PopAxisAlignedClip() };
        }
    }

    pub fn fill(&mut self, rect: Rect, color: Color) {
        if rect.w <= 0.0 || rect.h <= 0.0 || color.a <= 0.0 {
            return;
        }
        let Some(gpu) = &self.gpu else {
            return;
        };
        // SAFETY: указатель — на локальное значение; кисть и контекст живы.
        unsafe {
            gpu.brush.SetColor(&d2d_color(color));
            gpu.context.FillRectangle(&d2d_rect(rect), &gpu.brush);
        }
    }

    /// Строка `text` стилем `style`: `x` — левый край, `top` — верх строчного блока.
    pub fn text(&mut self, text: &str, x: f32, top: f32, style: Style, color: Color) {
        if text.is_empty() || color.a <= 0.0 {
            return;
        }
        if style.mono() && text.chars().count() <= MONO_BY_GLYPH {
            // По знакам: каждый знак — готовая разметка из кэша.
            let mut buffer = [0u8; 4];
            let mut x = x;
            for ch in text.chars() {
                if let Some(layout) = self.text.layout(ch.encode_utf8(&mut buffer), style) {
                    self.draw_layout(&layout, x, top, color);
                    x += advance(&layout);
                }
            }
            return;
        }
        if let Some(layout) = self.text.layout(text, style) {
            self.draw_layout(&layout, x, top, color);
        }
    }

    fn draw_layout(&self, layout: &IDWriteTextLayout, x: f32, y: f32, color: Color) {
        let Some(gpu) = &self.gpu else {
            return;
        };
        // Тип точки Direct2D живёт в крейте windows-numerics, который `windows` не реэкспортирует;
        // берём его через поле структуры, чтобы не заводить ради одной точки зависимость.
        let mut anchor = D2D1_ELLIPSE::default();
        anchor.point.X = x;
        anchor.point.Y = y;
        // SAFETY: разметка и кисть живы; контекст рисует.
        unsafe {
            gpu.brush.SetColor(&d2d_color(color));
            gpu.context.DrawTextLayout(
                anchor.point,
                layout,
                &gpu.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }

    /// Пишет ошибку отрисовки в журнал, но не чаще одного раза подряд: кадров много.
    fn report(&mut self, action: &str, error: &windows::core::Error) {
        let code = error.code().0;
        if self.reported != Some(code) {
            self.reported = Some(code);
            log::error(&format!("Drawing, {action}"), error);
        }
    }
}

/// Кадр окна в пикселях — ровно размер окна при этом масштабе.
fn frame_size(scale: f32) -> (u32, u32) {
    let (width, height) = layout::size_px(scale);
    (width.max(1) as u32, height.max(1) as u32)
}

fn d2d_rect(rect: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: rect.x,
        top: rect.y,
        right: rect.right(),
        bottom: rect.bottom(),
    }
}

fn d2d_color(color: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: color.r,
        g: color.g,
        b: color.b,
        a: color.a,
    }
}
