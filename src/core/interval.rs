//! Окно полоски: свечи 15m или 1h. Переключатель меняет окно всей полоски.

use serde::{Deserialize, Serialize};

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 60 * MINUTE_MS;
pub const DAY_MS: i64 = 24 * HOUR_MS;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Interval {
    #[default]
    #[serde(rename = "15m")]
    M15,
    #[serde(rename = "1h")]
    H1,
}

impl Interval {
    pub const ALL: [Self; 2] = [Self::M15, Self::H1];

    /// Длина свечи, мс.
    pub const fn ms(self) -> i64 {
        match self {
            Self::M15 => 15 * MINUTE_MS,
            Self::H1 => HOUR_MS,
        }
    }

    /// Баров в полосе: 9 часов по 15 минут или сутки по часу.
    pub const fn bars(self) -> usize {
        match self {
            Self::M15 => 36,
            Self::H1 => 24,
        }
    }

    /// Имя интервала в запросах Binance.
    pub const fn binance(self) -> &'static str {
        match self {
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
            Self::M15 => "15м",
            Self::H1 => "1ч",
        }
    }

    /// За какой срок итог OI под полосой.
    pub const fn span(self) -> &'static str {
        match self {
            Self::M15 => "за 9 ч",
            Self::H1 => "за сутки",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::M15 => 0,
            Self::H1 => 1,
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
        assert_eq!(Interval::from_binance("5m"), None);
        assert_eq!(
            Interval::M15.bars() as i64 * Interval::M15.ms(),
            9 * HOUR_MS
        );
        assert_eq!(Interval::H1.bars() as i64 * Interval::H1.ms(), DAY_MS);
    }
}
