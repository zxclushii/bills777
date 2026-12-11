//! Значок `assets/icon/bills777.ico` вшивается в exe ресурсом: его показывает Проводник, а трей
//! берёт оттуда картинку своего размера (`win/tray.rs`).
//!
//! Без новой зависимости и без rc.exe: файл ресурсов (.res) собирается здесь из .ico, а
//! компоновщик MSVC принимает .res на вход и сам переводит его в COFF. Раскладка — по
//! документации Microsoft «Resource File Formats» (RESOURCEHEADER, порядковые номера 0xFFFF)
//! и «Icons» (ICONDIR, ICONDIRENTRY и GRPICONDIRENTRY): каждая картинка .ico — ресурс RT_ICON,
//! список картинок — ресурс RT_GROUP_ICON. Сверено побайтно с выводом rc.exe для `ICON`.

use std::env;
use std::fs;
use std::path::PathBuf;

const ICON: &str = "assets/icon/bills777.ico";
/// Номер группы значка в ресурсах; тот же номер у трея (`win/tray.rs`).
const ICON_ID: u16 = 1;
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// Флаги памяти, как у rc.exe: MOVEABLE | DISCARDABLE у картинок, ещё и PURE у группы.
/// Win32 их не читает, но так файл совпадает с выводом rc.exe.
const FLAGS_ICON: u16 = 0x1010;
const FLAGS_GROUP: u16 = 0x1030;
/// Язык ресурсов — нейтральный: такой находится при любом языке системы.
const LANG_NEUTRAL: u16 = 0;
/// ICONDIR — 6 байт, ICONDIRENTRY — 16.
const DIR_SIZE: usize = 6;
const ENTRY_SIZE: usize = 16;
/// Первые 12 байт записи — размер, цвета, плоскости, биты и длина — у ICONDIRENTRY
/// и GRPICONDIRENTRY общие; дальше у файла смещение, у ресурса — номер.
const SHARED_ENTRY: usize = 12;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    if let Err(error) = embed_icon() {
        // Без значка exe не собирается: трей ищет его в ресурсах.
        eprintln!("bills777: {error}");
        std::process::exit(1);
    }
}

fn embed_icon() -> Result<(), String> {
    // На других системах собирается только ядро ради тестов — значок там не нужен.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env != "msvc" {
        return Err(format!(
            "the icon is embedded for the MSVC linker, the target environment is {target_env:?}: \
             build with the x86_64-pc-windows-msvc toolchain"
        ));
    }
    let ico = fs::read(ICON).map_err(|error| format!("could not read {ICON}: {error}"))?;
    let res = res_from_ico(&ico).map_err(|error| format!("{ICON}: {error}"))?;
    let out_dir = env::var("OUT_DIR").map_err(|error| format!("no OUT_DIR from cargo: {error}"))?;
    let path = PathBuf::from(out_dir).join("bills777.res");
    fs::write(&path, res)
        .map_err(|error| format!("could not write {}: {error}", path.display()))?;
    // Ресурс нужен exe полоски; cargo отдаёт его и сборке её тестов — им он не мешает.
    println!("cargo:rustc-link-arg-bins={}", path.display());
    Ok(())
}

/// Файл ресурсов из .ico: пустая первая запись (с неё начинается любой .res), картинки —
/// RT_ICON с номерами 1…n, их список — RT_GROUP_ICON номер `ICON_ID`.
fn res_from_ico(ico: &[u8]) -> Result<Vec<u8>, String> {
    let word = |at: usize| {
        ico.get(at..at + 2)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
            .ok_or_else(|| {
                format!(
                    "the file ends at byte {}, inside the icon directory",
                    ico.len()
                )
            })
    };
    let dword = |at: usize| {
        ico.get(at..at + 4)
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .ok_or_else(|| {
                format!(
                    "the file ends at byte {}, inside the icon directory",
                    ico.len()
                )
            })
    };
    // ICONDIR: 0, тип 1 (значок), число картинок.
    if word(0)? != 0 || word(2)? != 1 {
        return Err("not an icon file: the header is not ICONDIR of type 1".to_owned());
    }
    let count = word(4)?;
    if count == 0 {
        return Err("the icon has no pictures".to_owned());
    }

    let mut res = Vec::with_capacity(ico.len() + 64 * usize::from(count));
    push_resource(&mut res, 0, 0, 0, &[]);
    let mut group = Vec::with_capacity(DIR_SIZE + 14 * usize::from(count));
    group.extend_from_slice(&ico[..DIR_SIZE]);
    for index in 0..count {
        let entry = DIR_SIZE + ENTRY_SIZE * usize::from(index);
        let size = dword(entry + 8)? as usize;
        let offset = dword(entry + 12)? as usize;
        let picture = offset
            .checked_add(size)
            .and_then(|end| ico.get(offset..end))
            .ok_or_else(|| {
                format!(
                    "picture {index} ({size} bytes at {offset}) lies outside the file of {} bytes",
                    ico.len()
                )
            })?;
        let id = index + 1;
        push_resource(&mut res, RT_ICON, id, FLAGS_ICON, picture);
        group.extend_from_slice(&ico[entry..entry + SHARED_ENTRY]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_resource(&mut res, RT_GROUP_ICON, ICON_ID, FLAGS_GROUP, &group);
    Ok(res)
}

/// Запись .res: RESOURCEHEADER из 32 байт (тип и имя — порядковыми номерами), данные и
/// выравнивание до 4 байт.
fn push_resource(res: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    let size = u32::try_from(data.len())
        .expect("a picture's length comes from a 32-bit field of the .ico, the group is tiny");
    res.extend_from_slice(&size.to_le_bytes()); // DataSize
    res.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    for ordinal in [kind, name] {
        res.extend_from_slice(&0xFFFFu16.to_le_bytes());
        res.extend_from_slice(&ordinal.to_le_bytes());
    }
    res.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    res.extend_from_slice(&flags.to_le_bytes()); // MemoryFlags
    res.extend_from_slice(&LANG_NEUTRAL.to_le_bytes()); // LanguageId
    res.extend_from_slice(&0u32.to_le_bytes()); // Version
    res.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    res.extend_from_slice(data);
    res.resize(res.len().next_multiple_of(4), 0);
}
