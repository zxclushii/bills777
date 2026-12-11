//! IBM Plex Mono, вшитый в программу, как в shenlou: цифры, строка OI, итог и переключатель.
//! DirectWrite читает шрифт прямо из памяти exe; в системе он не устанавливается.

use anyhow::{Context, Result};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFactory5, IDWriteFontCollection, IDWriteInMemoryFontFileLoader,
};
use windows::core::{IUnknown, Interface};

/// Имя семейства — как записано в самом файле шрифта.
pub const MONO: &str = "IBM Plex Mono";

const FILE: &[u8] = include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf");

/// Собирает вшитый шрифт в отдельную коллекцию. Нужен DirectWrite из Windows 10 1703
/// или новее (`IDWriteFactory5`).
pub fn load(dwrite: &IDWriteFactory) -> Result<IDWriteFontCollection> {
    let factory: IDWriteFactory5 = dwrite
        .cast()
        .context("DirectWrite is too old for embedded fonts")?;
    // SAFETY: данные шрифта статические и живут всё время работы программы; без владельца
    // загрузчик копирует их к себе. Все интерфейсы освобождаются сами.
    unsafe {
        let loader: IDWriteInMemoryFontFileLoader = factory
            .CreateInMemoryFontFileLoader()
            .context("the in-memory font loader was not created")?;
        dwrite
            .RegisterFontFileLoader(&loader)
            .context("the in-memory font loader was not registered")?;
        let builder = factory
            .CreateFontSetBuilder()
            .context("the font set was not started")?;
        let file = loader
            .CreateInMemoryFontFileReference(
                dwrite,
                FILE.as_ptr().cast(),
                FILE.len() as u32,
                None::<&IUnknown>,
            )
            .context("the embedded font was not read")?;
        builder
            .AddFontFile(&file)
            .context("the embedded font was not added to the set")?;
        let set = builder
            .CreateFontSet()
            .context("the font set was not built")?;
        factory
            .CreateFontCollectionFromFontSet(&set)
            .and_then(|collection| collection.cast())
            .context("the font collection was not built")
    }
}
