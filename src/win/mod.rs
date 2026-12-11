//! Всё, что зовёт Windows: окно, рисование, сеть, трей, файлы. Логика — в `core`.

mod app;
mod autostart;
mod binance;
mod clock;
mod dwm;
mod events;
mod fonts;
mod http;
mod log;
mod painter;
mod paths;
mod render;
mod saver;
mod tray;
mod yahoo;

/// Запускает полоску; возвращает код выхода процесса.
pub fn run() -> i32 {
    match app::run() {
        Ok(()) => 0,
        Err(error) => {
            // Журнал заведён, если дошли до папки настроек; раньше писать некуда.
            log::error("bills777 did not start", format!("{error:#}"));
            1
        }
    }
}
