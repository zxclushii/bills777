//! Значок в трее, как у shenlou: блик на тёмном квадрате (`core::tray_icon`), скрытое окно
//! для щелчков и меню «Поверх всех окон», «Запускать с Windows», «Выход».

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DestroyIcon, DestroyMenu,
    DestroyWindow, GetCursorPos, GetSystemMetrics, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, PostMessageW, SM_CXSMICON, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::events::WM_APP_TRAY;
use super::log;
use crate::core::geometry::Pixels;
use crate::core::tray_icon;

/// Класс скрытого окна значка.
pub const CLASS: PCWSTR = w!("bills777.Tray");
const ID: u32 = 1;
const TIP: &str = "bills777";
const MENU_TOPMOST: usize = 1;
const MENU_AUTOSTART: usize = 2;
const MENU_EXIT: usize = 3;

/// Пункт меню значка.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Topmost,
    Autostart,
    Exit,
}

pub struct Tray {
    window: HWND,
    icon: HICON,
}

impl Tray {
    /// Окно значка (класс `CLASS` уже зарегистрирован) и сам значок в трее.
    pub fn create(instance: HINSTANCE) -> Result<Self> {
        // SAFETY: класс зарегистрирован при старте; строки статические.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!("bills777.Tray"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .context("could not create the window for the tray icon")?;
        // SAFETY: функция только читает системную настройку.
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        let icon = match icon_from_pixels(&tray_icon::app_icon(size as u32)) {
            Ok(icon) => icon,
            Err(error) => {
                // SAFETY: окно создано выше этим потоком и больше нигде не используется.
                // Не закрылось — закроется с процессом: главное здесь — ошибка значка.
                unsafe {
                    let _ = DestroyWindow(window);
                }
                return Err(error);
            }
        };
        let tray = Self { window, icon };
        tray.add();
        Ok(tray)
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        // Последняя ячейка остаётся нулём — концом строки.
        let room = data.szTip.len() - 1;
        for (slot, unit) in data.szTip[..room].iter_mut().zip(TIP.encode_utf16()) {
            *slot = unit;
        }
        data
    }

    /// Значок в трей; после перезапуска Explorer — заново.
    pub fn add(&self) {
        // SAFETY: структура живёт дольше вызова.
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &self.data()) }.as_bool() {
            log::write(
                "The tray icon was not added (the taskbar is not ready yet or unavailable).",
            );
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: структура живёт дольше вызова; значок уничтожается после того, как убран
        // из трея; окно создано этим потоком. Ошибки при выходе обработать нечем.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            let _ = DestroyIcon(self.icon);
            let _ = DestroyWindow(self.window);
        }
    }
}

/// Меню у курсора. `None` — закрыли мимо.
pub fn menu(window: HWND, topmost: bool, autostart: bool) -> Option<Command> {
    let checked = |on: bool| {
        if on {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        }
    };
    // SAFETY: меню создаётся и уничтожается здесь же; окно принадлежит этому потоку; строки
    // статические.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            log::write("The tray menu was not created.");
            return None;
        };
        let built = AppendMenuW(menu, checked(topmost), MENU_TOPMOST, w!("Поверх всех окон"))
            .and_then(|()| {
                AppendMenuW(
                    menu,
                    checked(autostart),
                    MENU_AUTOSTART,
                    w!("Запускать с Windows"),
                )
            })
            .and_then(|()| AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()))
            .and_then(|()| AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("Выход")));
        if let Err(error) = built {
            log::error("The tray menu was not built", error);
            // Меню не уничтожилось — уйдёт с процессом; показывать его всё равно нечего.
            let _ = DestroyMenu(menu);
            return None;
        }

        let mut point = POINT::default();
        // Не узнали, где курсор, — меню встанет в левом верхнем углу, но откроется.
        let _ = GetCursorPos(&mut point);
        // Иначе меню не закроется щелчком мимо (документация TrackPopupMenu). Активным
        // становится скрытое окно значка, не полоска.
        let _ = SetForegroundWindow(window);
        let command = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN).0,
            point.x,
            point.y,
            window,
            None,
        );
        // Так советует та же документация: иначе меню иногда не закрывается со второго раза.
        // Не дошло или не уничтожилось — меню уже закрыто, выбор сделан: ошибки ни на что
        // не влияют.
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match command.0 as usize {
            MENU_TOPMOST => Some(Command::Topmost),
            MENU_AUTOSTART => Some(Command::Autostart),
            MENU_EXIT => Some(Command::Exit),
            _ => None,
        }
    }
}

/// Значок Windows из картинки BGRA с предумноженной прозрачностью.
fn icon_from_pixels(pixels: &Pixels) -> Result<HICON> {
    let (width, height) = (pixels.width as i32, pixels.height as i32);
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height; // строки сверху вниз
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB.0;

    // SAFETY: растр выделен ровно на width × height точек по 4 байта, столько и копируется;
    // оба растра удаляются после создания значка — значок хранит свои копии.
    unsafe {
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)
            .context("could not create the icon bitmap")?;
        if bits.is_null() {
            // Растр не удалился — уйдёт с процессом; значка всё равно не будет.
            let _ = DeleteObject(color.into());
            anyhow::bail!("the icon bitmap has no pixels");
        }
        let target = std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixels.bgra.len());
        // Значки Windows хранят цвет без предумножения на прозрачность.
        for (out, point) in target
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixels.bgra.as_chunks::<4>().0)
        {
            let alpha = u32::from(point[3]);
            for channel in 0..3 {
                out[channel] = (u32::from(point[channel]) * 255)
                    .checked_div(alpha)
                    .map_or(0, |value| value.min(255) as u8);
            }
            out[3] = point[3];
        }
        let mask = CreateBitmap(width, height, 1, 1, None);
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        });
        // Растры больше не нужны: значок хранит свои копии. Не удалились — уйдут с процессом.
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.context("could not create the icon")
    }
}
