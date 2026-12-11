//! Небольшой журнал ошибок в `%AppData%\bills777\log.txt`. Пишется только при сбоях и важных
//! событиях связи; больше 256 КБ — начинается заново.

use std::borrow::Cow;
use std::fmt::Display;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use windows::Win32::System::SystemInformation::GetLocalTime;

const MAX_BYTES: u64 = 256 * 1024;

static FILE: OnceLock<PathBuf> = OnceLock::new();
static GATE: Mutex<()> = Mutex::new(());

/// Задаёт папку журнала. До вызова записи молча пропускаются.
pub fn init(directory: &std::path::Path) {
    // Повторный вызов ничего не меняет: путь задаётся один раз при старте.
    let _ = FILE.set(directory.join("log.txt"));
}

pub fn write(message: impl AsRef<str>) {
    let Some(path) = FILE.get() else {
        return;
    };
    // Журнал не должен ронять приложение: отравленный замок и ошибки диска пропускаем —
    // сообщить о них всё равно некуда.
    let _guard = GATE.lock();

    if fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_BYTES) {
        let _ = fs::remove_file(path); // журнал не растёт бесконечно
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    // SAFETY: функция только читает системные часы.
    let now = unsafe { GetLocalTime() };
    let line = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {}\r\n",
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
        message.as_ref()
    );
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Запись об ошибке: что делали и чем кончилось.
pub fn error(action: &str, error: impl Display) {
    write(format!("{action}: {error}"));
}

/// Имя файла или папки без пути — для журнала: в полном пути бывает имя пользователя.
pub fn name(path: &Path) -> Cow<'_, str> {
    path.file_name()
        .map_or(Cow::Borrowed("?"), |name| name.to_string_lossy())
}
