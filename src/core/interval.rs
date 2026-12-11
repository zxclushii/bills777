//! Окно полоски: свечи 5m, 15m или 1h. Переключатель меняет окно всей полоски.

use serde::{Deserialize, Serialize};

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 60 * MINUTE_MS;
pub const DAY_MS: i64 = 24 * HOUR_MS;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Interval {
    #[serde(rename = "5m")]
    M5,
    #[default]
    #[serde(rename = "15m")]
    M15,
    #[serde(rename = "1h")]
    H1,
}

impl Interval {
    /// Сколько окон; данные окон лежат в массивах такой длины по `index`.
    pub const COUNT: usize = 3;
    /// В порядке переключателя.
    pub const ALL: [Self; Self::COUNT] = [Self::M5, Self::M15, Self::H1];
    /// Самое короткое окно: границы свечей остальных окон лежат на его сетке.
    pub const FINEST: Self = Self::M5;

    /// Длина свечи, мс.
    pub const fn ms(self) -> i64 {
        match self {
            Self::M5 => 5 * MINUTE_MS,
            Self::M15 => 15 * MINUTE_MS,
            Self::H1 => HOUR_MS,
        }
    }

    /// Баров в полосе: 3 часа по 5 минут, 9 часов по 15 минут или сутки по часу.
    pub const fn bars(self) -> usize {
        match self {
            Self::M5 | Self::M15 => 36,
            Self::H1 => 24,
        }
    }

    /// Имя интервала в запросах Binance.
    pub const fn binance(self) -> &'static str {
        match self {
            Self::M5 => "5m",
            Self::M15 => "15m",
            Self::H1 => "1h",
        }
    }

    pub fn from_binance(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|interval| interval.binance() == text)
    }

    /// Подпись на переключателе и в подписи XAU.
    pub const fn label(self) -> &'static str {
        match self {
            Self::M5 => "5м",
            Self::M15 => "15м",
            Self::H1 => "1ч",
        }
    }

    /// За какой срок итог OI под полосой.
    pub const fn span(self) -> &'static str {
        match self {
            Self::M5 => "за 3 ч",
            Self::M15 => "за 9 ч",
            Self::H1 => "за сутки",
        }
    }

    /// Место окна в `ALL` и в массивах данных окон.
    pub const fn index(self) -> usize {
        match self {
            Self::M5 => 0,
            Self::M15 => 1,
            Self::H1 => 2,
        }
    }

    /// Начало свечи, в которую попадает момент `ms` (UTC).
    pub const fn open_of(self, ms: i64) -> i64 {
        ms.div_euclid(self.ms()) * self.ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candle_starts_on_the_grid() {
        // 10.12.2026 21:07:30 UTC.
        let moment = 1_796_936_850_000;
        assert_eq!(Interval::M5.open_of(moment), 1_796_936_700_000);
        assert_eq!(Interval::M15.open_of(moment), 1_796_936_400_000);
        assert_eq!(Interval::H1.open_of(moment), 1_796_936_400_000);
        assert_eq!(Interval::M15.open_of(1_796_936_400_000), 1_796_936_400_000);
        assert_eq!(Interval::M15.open_of(-1), -Interval::M15.ms());
    }

    #[test]
    fn names_round_trip() {
        for interval in Interval::ALL {
            assert_eq!(Interval::from_binance(interval.binance()), Some(interval));
        }
        assert_eq!(Interval::from_binance("30m"), None);
        assert_eq!(Interval::M5.bars() as i64 * Interval::M5.ms(), 3 * HOUR_MS);
        assert_eq!(
            Interval::M15.bars() as i64 * Interval::M15.ms(),
            9 * HOUR_MS
        );
        assert_eq!(Interval::H1.bars() as i64 * Interval::H1.ms(), DAY_MS);
    }

    #[test]
    fn every_window_sits_on_the_finest_grid_and_in_its_slot() {
        for (position, interval) in Interval::ALL.into_iter().enumerate() {
            assert_eq!(interval.index(), position);
            assert_eq!(interval.ms() % Interval::FINEST.ms(), 0, "{interval:?}");
            assert!(interval.ms() >= Interval::FINEST.ms());
        }
    }
}
