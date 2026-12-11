//! Вся логика без единого вызова Windows: разбор ответов Binance и Yahoo, расчёты свечей,
//! вердикт, форматы, раскладка полоски. Тесты этой части идут на любой ОС.

pub mod binance;
pub mod comex;
pub mod fade;
pub mod feed;
pub mod format;
pub mod geometry;
pub mod interval;
pub mod layout;
pub mod lru;
pub mod market;
pub mod nytime;
pub mod placement;
pub mod settings;
pub mod star;
pub mod tray_icon;
pub mod view;
pub mod yahoo;
