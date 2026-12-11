//! Связь с Binance без единого вызова Windows: адреса, паузы между попытками, сторож тишины
//! и состояние связи для плашки вердикта. Само соединение — в `win/binance.rs`.

/// Хосты Binance — вместе с Yahoo единственные адреса, куда bills777 ходит в сеть.
pub const REST_HOST: &str = "fapi.binance.com";
pub const STREAM_HOST: &str = "fstream.binance.com";
/// Один комбинированный поток: свечи 5m, 15m и 1h и mark price раз в секунду.
pub const STREAM_PATH: &str = "/market/stream?streams=xauusdt@kline_5m/xauusdt@kline_15m/\
                               xauusdt@kline_1h/xauusdt@markPrice@1s";
pub const SYMBOL: &str = "XAUUSDT";

/// Паузы перед повторной попыткой, секунды: после каждой неудачи — следующая.
pub const RETRY_S: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// Соединение, прожившее столько, считается устойчивым: следующий обрыв — снова с 1 секунды.
pub const STABLE_S: u64 = 60;
/// Биржа закрыта для этой сети (451, 403): пробуем снова раз в 5 минут.
pub const BLOCKED_RETRY_S: u64 = 300;
/// Поток молчит дольше — это обрыв: переподключение и «нет связи». Свечи идут раз в 250 мс,
/// mark price — раз в секунду.
pub const SILENCE_S: u64 = 15;
/// Свежий OI старше этого — данные полоски врут: тоже обрыв.
pub const OI_STALE_S: u64 = 30;

/// Связь с Binance — для плашки вердикта.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedState {
    /// Идёт попытка подключиться и загрузить историю. `after_failure` — до этого был обрыв:
    /// тогда плашка говорит «нет связи», а не «загрузка».
    Connecting { after_failure: bool },
    /// Поток открыт, история загружена.
    Online,
    /// Связи нет; следующая попытка в этот момент (мс UTC).
    Offline { retry_at_utc_ms: i64 },
    /// Биржа отвечает «недоступно в вашей стране» (451) или «запрещено» (403).
    Blocked { code: u32 },
}

impl FeedState {
    /// Нет связи: данные полоски приглушены.
    pub fn is_down(self) -> bool {
        matches!(
            self,
            Self::Offline { .. }
                | Self::Blocked { .. }
                | Self::Connecting {
                    after_failure: true
                }
        )
    }
}

/// Сколько целых секунд до повторной попытки: «повтор через N с». До целой секунды вверх:
/// «через 0 с» выглядело бы как зависание.
pub fn seconds_left(retry_at_utc_ms: i64, now_utc_ms: i64) -> i64 {
    ((retry_at_utc_ms - now_utc_ms).max(0) + 999) / 1000
}

/// Паузы между попытками: 1, 2, 5, 10, 30, 60 секунд и дальше по 60. Устойчивое соединение
/// (прожившее минуту) сбрасывает счёт.
#[derive(Clone, Copy, Debug, Default)]
pub struct Backoff {
    failures: usize,
}

impl Backoff {
    /// Соединение закончилось, прожив `lived_s` секунд (0 — не открылось вовсе): сколько ждать.
    pub fn next_delay_s(&mut self, lived_s: u64) -> u64 {
        if lived_s >= STABLE_S {
            self.failures = 0;
        }
        let delay = RETRY_S[self.failures.min(RETRY_S.len() - 1)];
        self.failures += 1;
        delay
    }

    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_resets_after_a_stable_minute() {
        let mut backoff = Backoff::default();
        let delays: Vec<u64> = (0..8).map(|_| backoff.next_delay_s(0)).collect();
        assert_eq!(delays, [1, 2, 5, 10, 30, 60, 60, 60]);
        assert_eq!(backoff.next_delay_s(59), 60, "минуту не продержалось");
        assert_eq!(
            backoff.next_delay_s(STABLE_S),
            1,
            "устойчивое — счёт заново"
        );
        assert_eq!(backoff.next_delay_s(0), 2);
        backoff.reset();
        assert_eq!(backoff.next_delay_s(0), 1);
    }

    #[test]
    fn countdown_rounds_up_to_whole_seconds() {
        assert_eq!(seconds_left(10_000, 400), 10);
        assert_eq!(seconds_left(10_000, 9_001), 1);
        assert_eq!(seconds_left(10_000, 10_000), 0);
        assert_eq!(seconds_left(10_000, 12_000), 0);
    }

    #[test]
    fn down_states_dim_the_strip() {
        assert!(!FeedState::Online.is_down());
        assert!(
            !FeedState::Connecting {
                after_failure: false
            }
            .is_down()
        );
        assert!(
            FeedState::Connecting {
                after_failure: true
            }
            .is_down()
        );
        assert!(FeedState::Offline { retry_at_utc_ms: 0 }.is_down());
        assert!(FeedState::Blocked { code: 451 }.is_down());
    }

    #[test]
    fn one_combined_stream_on_the_market_route() {
        assert!(STREAM_PATH.starts_with("/market/stream?streams="));
        let streams: Vec<&str> = STREAM_PATH
            .split_once('=')
            .map(|(_, list)| list.split('/').collect())
            .unwrap_or_default();
        assert_eq!(
            streams,
            [
                "xauusdt@kline_5m",
                "xauusdt@kline_15m",
                "xauusdt@kline_1h",
                "xauusdt@markPrice@1s"
            ]
        );
    }
}
