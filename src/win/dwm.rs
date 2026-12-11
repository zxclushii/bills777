//! Углы и кромка окна от системы, как в shenlou. Отличие одно: радиус малый
//! (`DWMWCP_ROUNDSMALL`) — плашки стоят в 3 пунктах от края, и обычный почти упирается в их углы.
//!
//! `DWMWA_WINDOW_CORNER_PREFERENCE` и `DWMWA_BORDER_COLOR` работают с Windows 11 build 22000;
//! на Windows 10 вызов не проходит: углы остаются прямыми, кромку рисует сама полоска.

use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUNDSMALL, DwmSetWindowAttribute,
};

use crate::core::geometry::Color;

/// Просит систему скруглить углы окна. `false` — система так не умеет (Windows 10).
pub fn round_corners(window: HWND) -> bool {
    let preference: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUNDSMALL;
    // SAFETY: указатель — на локальное значение ровно того размера, что передан.
    unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const preference).cast(),
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    }
    .is_ok()
}

/// Цвет системной кромки. Прозрачности у COLORREF нет: `#363636` — уже белый 18 % поверх
/// фона полоски.
pub fn set_border(window: HWND, color: Color) -> windows::core::Result<()> {
    let (r, g, b) = color.to_rgb8();
    let value = COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16));
    // SAFETY: указатель — на локальное значение ровно того размера, что передан.
    unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_BORDER_COLOR,
            (&raw const value).cast(),
            size_of::<COLORREF>() as u32,
        )
    }
}
