//! «Запускать с Windows»: значение `bills777` в `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`,
//! как у shenlou (`win/services/autostart.rs`). По умолчанию выключено: включает только галка
//! в трее.

use std::path::Path;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

use super::log;

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE_NAME: PCWSTR = w!("bills777");

pub fn is_enabled() -> bool {
    Key::create(RUN_KEY)
        .ok()
        .and_then(|key| key.string(VALUE_NAME))
        .is_some()
}

pub fn set_enabled(enabled: bool) -> Result<()> {
    let key = Key::create(RUN_KEY)?;
    if enabled {
        let path = std::env::current_exe().context("Windows did not give the program path")?;
        key.set_string(VALUE_NAME, &format!("\"{}\"", path.display()))
    } else {
        key.delete(VALUE_NAME)
    }
}

/// Автозапуск включён, но exe с тех пор перенесли и по старому пути его нет — запись ведёт
/// в никуда; чиним её на текущий путь, как shenlou. Выключенный автозапуск не трогаем.
pub fn repair() {
    let Some(registered) = Key::create(RUN_KEY)
        .ok()
        .and_then(|key| key.string(VALUE_NAME))
    else {
        return;
    };
    if Path::new(registered.trim_matches('"')).exists() {
        return;
    }
    if let Err(error) = set_enabled(true) {
        log::error("Autostart was not repaired", format!("{error:#}"));
    }
}

/// Ключ реестра пользователя; создаётся, если его нет, и закрывается сам.
struct Key(HKEY);

impl Key {
    fn create(path: PCWSTR) -> Result<Self> {
        let mut key = HKEY::default();
        // SAFETY: строка пути статическая; ключ закрывается в Drop.
        let result = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut key,
                None,
            )
        };
        check(result).context("the Run registry key did not open")?;
        Ok(Self(key))
    }

    fn string(&self, name: PCWSTR) -> Option<String> {
        let mut kind = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        // SAFETY: первый вызов только сообщает размер; второй пишет в буфер этого размера.
        let data = unsafe {
            if RegQueryValueExW(self.0, name, None, Some(&mut kind), None, Some(&mut size))
                != ERROR_SUCCESS
            {
                return None;
            }
            let mut data = vec![0u8; size as usize];
            let result = RegQueryValueExW(
                self.0,
                name,
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            );
            if result != ERROR_SUCCESS {
                return None;
            }
            data.truncate(size as usize);
            data
        };
        if kind != REG_SZ {
            return None;
        }
        let units: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        Some(
            String::from_utf16_lossy(&units)
                .trim_end_matches('\0')
                .to_owned(),
        )
    }

    fn set_string(&self, name: PCWSTR, value: &str) -> Result<()> {
        let data: Vec<u8> = value
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        // SAFETY: срез данных живёт дольше вызова.
        check(unsafe { RegSetValueExW(self.0, name, None, REG_SZ, Some(&data)) })
            .context("the autostart value was not written")
    }

    fn delete(&self, name: PCWSTR) -> Result<()> {
        // SAFETY: имя значения статическое.
        match unsafe { RegDeleteValueW(self.0, name) } {
            result if result == ERROR_SUCCESS || result == ERROR_FILE_NOT_FOUND => Ok(()),
            result => check(result).context("the autostart value was not deleted"),
        }
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: ключ открыт в `create` и закрывается один раз. Ошибку закрытия обработать нечем.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn check(result: WIN32_ERROR) -> Result<()> {
    if result == ERROR_SUCCESS {
        return Ok(());
    }
    bail!(
        "{}",
        windows::core::Error::from_hresult(result.to_hresult())
    )
}
