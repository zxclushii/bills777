//! Настройки на диске: чтение при запуске и запись в фоне — окно не ждёт диска. Запись идёт
//! через временный файл и переименование, как `write_atomically` в shenlou: оборванная запись
//! не оставляет полфайла.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result};

use super::log;
use crate::core::settings::Settings;

/// Что нашлось в файле настроек при запуске.
pub enum Loaded {
    /// Файл прочитан.
    File(Settings),
    /// Файла нет: первый запуск.
    Missing,
    /// Файл не читается или в нём ошибка: настройки по умолчанию, файл не перезаписывается
    /// (это следит `Settings::file_after_change`), причина — в журнале.
    Broken,
}

pub fn load(path: &Path) -> Loaded {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Loaded::Missing,
        Err(error) => {
            log::error(
                &format!("{} was not read, the defaults are used", log::name(path)),
                error,
            );
            return Loaded::Broken;
        }
    };
    match Settings::parse(&text) {
        Ok(settings) => Loaded::File(settings),
        Err(error) => {
            log::error(
                &format!(
                    "{} has an error, the defaults are used and the file is left as it is",
                    log::name(path)
                ),
                format!("{error:#}"),
            );
            Loaded::Broken
        }
    }
}

/// Поток записи: получает снимки настроек и пишет последний.
pub struct Saver {
    sender: Option<Sender<Settings>>,
    thread: Option<JoinHandle<()>>,
}

impl Saver {
    pub fn start(path: PathBuf) -> Self {
        let (sender, receiver) = channel();
        match thread::Builder::new()
            .name("bills777-settings".to_owned())
            .spawn(move || run(&path, &receiver))
        {
            Ok(thread) => Self {
                sender: Some(sender),
                thread: Some(thread),
            },
            Err(error) => {
                log::error(
                    "The settings thread did not start, settings are not saved",
                    error,
                );
                Self {
                    sender: None,
                    thread: None,
                }
            }
        }
    }

    pub fn save(&self, settings: &Settings) {
        if let Some(sender) = &self.sender {
            // Поток записи не работает (упал) — сохранять некому, причина уже в журнале.
            let _ = sender.send(settings.clone());
        }
    }

    /// Выход или конец сеанса Windows: дописать то, что в очереди, и дождаться.
    pub fn finish(&mut self) {
        drop(self.sender.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::write("The settings thread crashed; the last change may be lost.");
        }
    }
}

fn run(path: &Path, receiver: &Receiver<Settings>) {
    let mut reported: Option<String> = None;
    while let Ok(mut settings) = receiver.recv() {
        // Перетаскивание шлёт снимки пачкой — на диск идёт только последний.
        while let Ok(newer) = receiver.try_recv() {
            settings = newer;
        }
        match write(path, &settings) {
            Ok(()) => reported = None,
            Err(error) => {
                let text = format!("{error:#}");
                if reported.as_deref() != Some(text.as_str()) {
                    log::error("Settings were not saved", &text);
                    reported = Some(text);
                }
            }
        }
    }
}

fn write(path: &Path, settings: &Settings) -> Result<()> {
    let name = log::name(path);
    let current = match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("could not read {name}")),
    };
    let text = Settings::file_after_change(current.as_deref(), settings)
        .with_context(|| format!("{name} has an error and is left as it is"))?;
    if current.as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)
            .with_context(|| format!("could not create the folder {}", log::name(folder)))?;
    }
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, &text)
        .with_context(|| format!("could not write {}", log::name(&temporary)))?;
    // `fs::rename` заменяет существующий файл и на Windows (так сказано в его документации).
    fs::rename(&temporary, path)
        .with_context(|| format!("could not replace {name} with {}", log::name(&temporary)))
}
