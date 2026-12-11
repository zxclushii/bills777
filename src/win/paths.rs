//! Где лежат файлы полоски: `%AppData%\bills777` — настройки и журнал.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

#[derive(Clone, Debug)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    pub fn locate() -> Result<Self> {
        // SAFETY: функция возвращает строку, выделенную системой; она копируется и освобождается ниже.
        let root = unsafe {
            let raw = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, None)
                .context("Windows did not give the AppData folder path")?;
            let path = raw.to_string();
            CoTaskMemFree(Some(raw.0.cast_const().cast()));
            path.context("the AppData folder path has invalid characters")?
        };
        Ok(Self {
            root: PathBuf::from(root).join("bills777"),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }
}
