//! bills777: полоска над торговым экраном для перпа золота XAUUSDT на Binance. Словами отвечает
//! на четыре вопроса — кто двигает цену, бьют ли рыночными, гонятся ли за позицией, в деле ли
//! COMEX — и показывает историю OI за 3 часа, 9 часов или сутки.

// Без консольного окна рядом с полоской.
#![cfg_attr(windows, windows_subsystem = "windows")]
// На других системах собирается только ядро (ради тестов), и вызывать его там некому.
#![cfg_attr(not(windows), allow(dead_code))]

mod core;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    std::process::exit(win::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("bills777 runs only on Windows.");
    std::process::exit(1);
}
