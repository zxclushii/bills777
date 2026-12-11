//! Звезда — блик shenlou (`core::star`): картинка считается один раз под точный размер
//! в пикселях и кладётся точка в точку, так что тонкие лучи остаются чёткими линиями.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, ID2D1Bitmap1,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use super::{Painter, d2d_color, d2d_rect};
use crate::core::geometry::{Color, Rect};
use crate::core::star;

/// Блик на видеокарте: белый, покрытие — в прозрачности.
pub(super) struct Sprite {
    bitmap: ID2D1Bitmap1,
    /// Сторона в пикселях; нечётная, ядро — в середине центрального пикселя.
    side: u32,
}

impl Painter {
    /// Звезда в квадрате со стороной `size` с центром в (`cx`, `cy`): блик со слабым ореолом,
    /// как символ `glint` макета.
    pub fn star(&mut self, cx: f32, cy: f32, size: f32, color: Color) {
        if size <= 0.0 || color.a <= 0.0 {
            return;
        }
        // Луч — до края квадрата; длина в четвертях пикселя, чтобы разные масштабы
        // не плодили почти одинаковые картинки.
        let radius = (size / 2.0 * self.scale * 4.0).round() / 4.0;
        let key = radius.to_bits();
        if !self.sprites.contains_key(&key) {
            match self.make_sprite(radius) {
                Ok(sprite) => {
                    self.sprites.insert(key, sprite);
                }
                Err(error) => {
                    self.report("star", &error);
                    return;
                }
            }
        }
        let (Some(gpu), Some(sprite)) = (&self.gpu, self.sprites.get(&key)) else {
            return;
        };
        // Ядро — на центр ближайшего пикселя цели, картинка — точка в точку.
        let half = (sprite.side / 2) as f32;
        let left = (cx * self.scale).floor() - half;
        let top = (cy * self.scale).floor() - half;
        let side = sprite.side as f32 / self.scale;
        let destination = Rect::new(left / self.scale, top / self.scale, side, side);
        // SAFETY: картинка и кисть живы; прямоугольник — локальное значение. Маске прозрачности
        // нужно рисование без сглаживания; прежний режим возвращается сразу после.
        unsafe {
            gpu.brush.SetColor(&d2d_color(color));
            let previous = gpu.context.GetAntialiasMode();
            gpu.context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            gpu.context.FillOpacityMask(
                &sprite.bitmap,
                &gpu.brush,
                Some(&d2d_rect(destination)),
                None,
            );
            gpu.context.SetAntialiasMode(previous);
        }
    }

    /// Блик с лучами длиной `radius` пикселей — посчитанный и положенный на видеокарту.
    fn make_sprite(&self, radius: f32) -> windows::core::Result<Sprite> {
        let gpu = self
            .gpu
            .as_ref()
            .ok_or_else(|| windows::core::Error::new(E_FAIL, "no drawing device"))?;
        let glint = star::sprite(radius, true);
        // Белый с предумножением: каждый канал — покрытие.
        let bgra: Vec<u8> = glint
            .alpha
            .iter()
            .flat_map(|alpha| [(alpha.clamp(0.0, 1.0) * 255.0).round() as u8; 4])
            .collect();
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0 * self.scale,
            dpiY: 96.0 * self.scale,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: glint.side,
            height: glint.side,
        };
        // SAFETY: буфер держит ровно side × side точек по 4 байта, как говорит шаг строки.
        let bitmap = unsafe {
            gpu.context.CreateBitmap(
                size,
                Some(bgra.as_ptr().cast()),
                glint.side * 4,
                &properties,
            )?
        };
        Ok(Sprite {
            bitmap,
            side: glint.side,
        })
    }
}
