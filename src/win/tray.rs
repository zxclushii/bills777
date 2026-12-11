//! Значок в трее — картинка из ресурсов exe (`build.rs` вшивает `assets/icon/bills777.ico`),
//! скрытое окно для щелчков и меню «Поверх всех окон», «Запускать с Windows», «Выход».

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DestroyIcon, DestroyMenu, DestroyWindow,
    GetCursorPos, GetSystemMetrics, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, PostMessageW, SM_CXSMICON, SetForegroundWindow, TPM_BOTTOMALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::events::WM_APP_TRAY;
use super::log;

/// Класс скрытого окна значка.
pub const CLASS: PCWSTR = w!("bills777.Tray");
/// Номер значка в ресурсах exe — `ICON_ID` в `build.rs`.
const ICON_RESOURCE: u16 = 1;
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
        let icon = match load_icon(instance, size) {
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

/// Значок из ресурсов exe стороной `size` пикселей: Windows берёт картинку этого размера
/// (в .ico есть все размеры трея при масштабах 100–300 %), а нет такой — ближайшую.
fn load_icon(instance: HINSTANCE, size: i32) -> Result<HICON> {
    // Номер ресурса вместо имени — как MAKEINTRESOURCE: число в младших битах указателя.
    let name = PCWSTR(std::ptr::without_provenance(usize::from(ICON_RESOURCE)));
    // SAFETY: `instance` — модуль самой программы, `name` — номер ресурса, а не указатель на
    // строку; значок без LR_SHARED принадлежит нам и уничтожается в `Drop`.
    let handle = unsafe {
        LoadImageW(
            Some(instance),
            name,
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
    }
    .with_context(|| format!("could not load icon resource {ICON_RESOURCE} at {size} px"))?;
    Ok(HICON(handle.0))
}
