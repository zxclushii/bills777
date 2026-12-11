//! Данные Binance в памяти: свечи всех трёх окон, OI на границах свечей, премия и фандинг.
//! Все истории живут и обновляются всё время — переключение окна мгновенное.
//!
//! OI на границе: точка `openInterestHist` — это OI в её `timestamp`, поэтому конец свечи —
//! точка начала следующей. Границы лежат на сетке 5 минут: на ней же границы 15m и 1h, а точки
//! всех периодов на общей границе у Binance одинаковы (проверено 11.12.2026). Точку публикуют
//! с опозданием (до ~75 с); до неё берётся наш замер `/fapi/v1/openInterest`, ближайший
//! к границе и не дальше 10 с от неё, а пришедшая точка Binance его заменяет.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound;

use super::binance::Kline;
use super::interval::{DAY_MS, Interval, MINUTE_MS};

/// Свечей и премий каждого окна в памяти: полоса и запас на сдвиг.
const KEEP_CANDLES: usize = 48;
/// Наш замер годится для границы, если сделан не дальше 10 с от неё.
pub const SAMPLE_REACH_MS: i64 = 10_000;
/// Замеры живут полчаса: к этому времени у границы давно есть точка Binance или наш замер.
const SAMPLES_KEEP_MS: i64 = 30 * MINUTE_MS;
/// Сетка границ OI — свечи самого короткого окна.
const GRID: Interval = Interval::FINEST;
/// Точка Binance дальше этого от границы сетки — не точка границы.
const POINT_SLACK_MS: i64 = MINUTE_MS;
/// Точки OI старше — не нужны ни одной полосе.
const POINTS_KEEP_MS: i64 = DAY_MS + 2 * Interval::H1.ms();
/// Сколько прошедших границ разбирается за один замер (после сна или долгого обрыва): 8 по
/// 5 минут — дольше, чем живут замеры, так что ни одна граница с замером не пропадёт.
const SETTLE_AT_MOST: i64 = 8;

/// Откуда OI на границе.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OiSource {
    Binance,
    /// Наш замер, пока Binance не опубликовал точку.
    Sample,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OiPoint {
    pub value: f64,
    pub source: OiSource,
}

/// Всё, что грузится при подключении одним заходом.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    /// Свечи 5m, 15m и 1h — по `Interval::index`.
    pub klines: [Vec<Kline>; Interval::COUNT],
    /// Свечи премии тех же окон: время открытия и close (доля).
    pub premiums: [Vec<(i64, f64)>; Interval::COUNT],
    /// Точки `openInterestHist` всех трёх периодов.
    pub oi_points: Vec<(i64, f64)>,
    /// Прошедшие выплаты фандинга: время и ставка (доля).
    pub funding: Vec<(i64, f64)>,
    /// Замер `/fapi/v1/openInterest`.
    pub oi_sample: (i64, f64),
    /// Close текущей 1m-свечи премии (доля).
    pub premium_now: f64,
}

/// Выплата фандинга.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Payout {
    rate: f64,
    /// Из `/fapi/v1/fundingRate`; иначе — последняя ставка потока перед выплатой.
    official: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Market {
    candles: [BTreeMap<i64, Kline>; Interval::COUNT],
    premiums: [BTreeMap<i64, f64>; Interval::COUNT],
    oi_points: BTreeMap<i64, OiPoint>,
    /// Наши замеры OI: время Binance и значение, по возрастанию времени.
    samples: VecDeque<(i64, f64)>,
    /// Последняя граница сетки, для которой уже решено, нужен ли ей наш замер.
    settled_until: Option<i64>,
    premium_now: Option<f64>,
    /// Ставка (доля) и время следующей выплаты из потока mark price.
    mark: Option<(f64, i64)>,
    /// Прошедшие выплаты по времени, округлённому до минуты.
    payouts: BTreeMap<i64, Payout>,
    loaded: bool,
}

/// Время выплаты с точностью до минуты: Binance пишет его с лишними миллисекундами (…00004).
fn payout_key(time_ms: i64) -> i64 {
    (time_ms + MINUTE_MS / 2).div_euclid(MINUTE_MS) * MINUTE_MS
}

fn keep_last<V>(map: &mut BTreeMap<i64, V>, count: usize) {
    while map.len() > count {
        map.pop_first();
    }
}

impl Market {
    /// История загружена: полоске есть что показать.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// История после подключения: свечи, премии и фандинг заменяются целиком, точки OI
    /// и замеры добавляются к уже известным.
    pub fn load_history(&mut self, history: History) {
        for interval in Interval::ALL {
            let index = interval.index();
            self.candles[index] = history.klines[index]
                .iter()
                .map(|kline| (kline.open_ms, *kline))
                .collect();
            keep_last(&mut self.candles[index], KEEP_CANDLES);
            self.premiums[index] = history.premiums[index].iter().copied().collect();
            keep_last(&mut self.premiums[index], KEEP_CANDLES);
        }
        self.payouts.clear();
        self.apply_funding(&history.funding);
        self.apply_oi_points(&history.oi_points);
        self.apply_oi_sample(history.oi_sample.0, history.oi_sample.1);
        self.premium_now = Some(history.premium_now);
        self.loaded = true;
    }

    /// Свеча из потока: текущая обновляется, закрытая приходит последний раз с `x = true`.
    pub fn apply_kline(&mut self, interval: Interval, kline: Kline) {
        let candles = &mut self.candles[interval.index()];
        candles.insert(kline.open_ms, kline);
        keep_last(candles, KEEP_CANDLES);
    }

    /// Mark price: текущая ставка и время следующей выплаты. Время сдвинулось вперёд —
    /// прежняя выплата состоялась, и до ответа `fundingRate` её ставкой считается последняя
    /// ставка потока перед ней.
    pub fn apply_mark(&mut self, rate: f64, next_funding_ms: i64) {
        if let Some((previous_rate, previous_next)) = self.mark
            && payout_key(next_funding_ms) > payout_key(previous_next)
        {
            self.payouts
                .entry(payout_key(previous_next))
                .or_insert(Payout {
                    rate: previous_rate,
                    official: false,
                });
        }
        self.mark = Some((rate, next_funding_ms));
    }

    /// Официальные выплаты: заменяют предварительные на тех же минутах; предварительные
    /// раньше последней официальной без пары — ошибочные и уходят.
    pub fn apply_funding(&mut self, payouts: &[(i64, f64)]) {
        for (time, rate) in payouts {
            self.payouts.insert(
                payout_key(*time),
                Payout {
                    rate: *rate,
                    official: true,
                },
            );
        }
        if let Some(latest) = payouts.iter().map(|(time, _)| payout_key(*time)).max() {
            self.payouts
                .retain(|time, payout| payout.official || *time > latest);
        }
        let oldest_needed = self
            .payouts
            .keys()
            .next_back()
            .map_or(i64::MIN, |latest| latest - POINTS_KEEP_MS);
        self.payouts.retain(|time, _| *time >= oldest_needed);
    }

    /// Есть ли официальная выплата в эту минуту — для проверки замены предварительной.
    #[cfg(test)]
    pub fn has_official_payout(&self, time_ms: i64) -> bool {
        self.payouts
            .get(&payout_key(time_ms))
            .is_some_and(|payout| payout.official)
    }

    pub fn apply_premium_klines(&mut self, interval: Interval, klines: &[(i64, f64)]) {
        let premiums = &mut self.premiums[interval.index()];
        premiums.extend(klines.iter().copied());
        keep_last(premiums, KEEP_CANDLES);
    }

    pub fn apply_premium_now(&mut self, premium: f64) {
        self.premium_now = Some(premium);
    }

    /// Точки `openInterestHist`: ложатся на свою границу сетки и заменяют наш замер там.
    pub fn apply_oi_points(&mut self, points: &[(i64, f64)]) {
        let step = GRID.ms();
        for (time, value) in points {
            let boundary = (time + step / 2).div_euclid(step) * step;
            if (time - boundary).abs() <= POINT_SLACK_MS {
                self.oi_points.insert(
                    boundary,
                    OiPoint {
                        value: *value,
                        source: OiSource::Binance,
                    },
                );
            }
        }
        if let Some(latest) = self.oi_points.keys().next_back().copied() {
            self.oi_points
                .retain(|boundary, _| *boundary >= latest - POINTS_KEEP_MS);
        }
    }

    /// Наш замер OI (время — по часам Binance). Границы, от которых он ушёл дальше 10 с,
    /// получают ближайший к ним замер, если точки Binance у них ещё нет.
    pub fn apply_oi_sample(&mut self, time_ms: i64, value: f64) {
        match self.samples.back() {
            Some((last, _)) if *last > time_ms => return, // запоздалый ответ
            Some((last, _)) if *last == time_ms => {
                self.samples.pop_back();
            }
            _ => {}
        }
        self.samples.push_back((time_ms, value));
        while self
            .samples
            .front()
            .is_some_and(|(time, _)| *time < time_ms - SAMPLES_KEEP_MS)
        {
            self.samples.pop_front();
        }

        let step = GRID.ms();
        let ready = GRID.open_of(time_ms - SAMPLE_REACH_MS);
        let from = self
            .settled_until
            .map_or(ready, |settled| settled + step)
            .max(ready - (SETTLE_AT_MOST - 1) * step);
        let mut boundary = from;
        while boundary <= ready {
            if !self.oi_points.contains_key(&boundary)
                && let Some(value) = self.nearest_sample(boundary)
            {
                self.oi_points.insert(
                    boundary,
                    OiPoint {
                        value,
                        source: OiSource::Sample,
                    },
                );
            }
            boundary += step;
        }
        self.settled_until = Some(
            self.settled_until
                .map_or(ready, |settled| settled.max(ready)),
        );
    }

    /// Ближайший к границе наш замер не дальше 10 с от неё.
    fn nearest_sample(&self, boundary: i64) -> Option<f64> {
        self.samples
            .iter()
            .filter(|(time, _)| (time - boundary).abs() <= SAMPLE_REACH_MS)
            .min_by_key(|(time, _)| (time - boundary).abs())
            .map(|(_, value)| *value)
    }

    /// OI на границе свечи: точка Binance, наш закреплённый замер или пока ближайший замер.
    pub fn oi_at(&self, boundary: i64) -> Option<f64> {
        self.oi_points
            .get(&boundary)
            .map(|point| point.value)
            .or_else(|| self.nearest_sample(boundary))
    }

    /// Откуда OI на границе — для проверки замены замера точкой.
    #[cfg(test)]
    pub fn oi_source(&self, boundary: i64) -> Option<OiSource> {
        self.oi_points.get(&boundary).map(|point| point.source)
    }

    /// Последний замер OI: время и значение.
    pub fn oi_now(&self) -> Option<(i64, f64)> {
        self.samples.back().copied()
    }

    /// ΔOI свечи и OI на её конце; `None` — нет OI на начале или на конце. Конец текущей
    /// свечи — текущий OI; если её конец уже прошёл (новая свеча ещё не пришла из потока) и OI
    /// на нём известен — он.
    pub fn oi_change(
        &self,
        interval: Interval,
        open_ms: i64,
        current: bool,
        now_ms: i64,
    ) -> Option<(f64, f64)> {
        let start = self.oi_at(open_ms)?;
        let close_ms = open_ms + interval.ms();
        let at_close = || (close_ms <= now_ms).then(|| self.oi_at(close_ms)).flatten();
        let end = if current {
            at_close().or_else(|| self.oi_now().map(|(_, value)| value))?
        } else {
            self.oi_at(close_ms)?
        };
        Some((end - start, end))
    }

    pub fn candle(&self, interval: Interval, open_ms: i64) -> Option<Kline> {
        self.candles[interval.index()].get(&open_ms).copied()
    }

    /// Последняя свеча окна — текущая: поток всегда шлёт ту, что идёт.
    pub fn latest(&self, interval: Interval) -> Option<Kline> {
        self.candles[interval.index()]
            .last_key_value()
            .map(|(_, kline)| *kline)
    }

    /// Премия свечи (доля): close свечи премии того же окна.
    pub fn premium(&self, interval: Interval, open_ms: i64) -> Option<f64> {
        self.premiums[interval.index()].get(&open_ms).copied()
    }

    /// Живая премия (доля): close текущей 1m-свечи премии.
    pub fn premium_now(&self) -> Option<f64> {
        self.premium_now
    }

    /// Текущая ставка фандинга (доля).
    pub fn funding_now(&self) -> Option<f64> {
        self.mark.map(|(rate, _)| rate)
    }

    /// Фандинг прошлой свечи (доля): ставка первой выплаты после её начала; если выплаты
    /// ещё не было — текущая.
    pub fn funding_for(&self, open_ms: i64) -> Option<f64> {
        // Выплата ровно в начале свечи — уже не её: берётся следующая (как в макете).
        let open_minute = open_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
        self.payouts
            .range((Bound::Excluded(open_minute), Bound::Unbounded))
            .next()
            .map(|(_, payout)| payout.rate)
            .or_else(|| self.funding_now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::interval::HOUR_MS;

    /// 10.12.2026 21:00 UTC — начало свечи.
    const T: i64 = 1_796_936_400_000;
    const Q: i64 = 15 * MINUTE_MS;

    fn kline(open_ms: i64, close: f64) -> Kline {
        Kline {
            open_ms,
            open: close,
            close,
            volume: 10.0,
            taker_buy: 5.0,
        }
    }

    #[test]
    fn delta_oi_from_binance_points() {
        let mut market = Market::default();
        market.apply_oi_points(&[(T - Q, 99_786.0), (T, 99_237.0)]);
        market.apply_oi_sample(T + 7 * MINUTE_MS, 99_100.0);
        // Закрытая свеча — от точки до точки; текущая — от точки до свежего замера.
        let (change, end) = market
            .oi_change(Interval::M15, T - Q, false, T + 7 * MINUTE_MS)
            .expect("ΔOI");
        assert_eq!((change, end), (99_237.0 - 99_786.0, 99_237.0));
        let (change, end) = market
            .oi_change(Interval::M15, T, true, T + 7 * MINUTE_MS)
            .expect("ΔOI");
        assert_eq!((change, end), (99_100.0 - 99_237.0, 99_100.0));
        // Точка не точно на границе (Binance иногда пишет лишние миллисекунды) ложится на неё.
        market.apply_oi_points(&[(T - 2 * Q + 4, 100_000.0)]);
        assert_eq!(market.oi_at(T - 2 * Q), Some(100_000.0));
        // Посередине между границами сетки 5 минут — не точка границы.
        market.apply_oi_points(&[(T + 150_000, 1.0)]);
        assert_eq!(market.oi_at(T + 5 * MINUTE_MS), None);
        assert_eq!(market.oi_at(T), Some(99_237.0));
    }

    #[test]
    fn five_minute_boundaries_take_points_and_samples() {
        let five = Interval::M5.ms();
        let mut market = Market::default();
        // Точки 5m у T и T + 5 мин; у T + 10 мин точки ещё нет — её закрепит наш замер.
        market.apply_oi_points(&[(T, 99_000.0), (T + five, 99_050.0)]);
        market.apply_oi_sample(T + 2 * five - 1_000, 99_120.0);
        market.apply_oi_sample(T + 2 * five + 11_000, 99_130.0);
        assert_eq!(market.oi_source(T + five), Some(OiSource::Binance));
        assert_eq!(market.oi_source(T + 2 * five), Some(OiSource::Sample));
        let now = T + 2 * five + 11_000;
        let (change, end) = market
            .oi_change(Interval::M5, T + five, false, now)
            .expect("ΔOI закрытой 5m");
        assert_eq!((change, end), (99_120.0 - 99_050.0, 99_120.0));
        // Текущая 15m на тех же точках: начало — граница T, конец — свежий замер.
        let (change, _) = market
            .oi_change(Interval::M15, T, true, now)
            .expect("ΔOI текущей 15m");
        assert_eq!(change, 99_130.0 - 99_000.0);
    }

    #[test]
    fn delta_oi_from_our_sample_until_the_point_arrives() {
        let mut market = Market::default();
        market.apply_oi_points(&[(T - Q, 99_786.0)]);
        // Замеры каждые 5 с вокруг границы T; ближайший к ней — за 2 с до.
        for (offset, value) in [(-7_000, 99_300.0), (-2_000, 99_250.0), (3_000, 99_240.0)] {
            market.apply_oi_sample(T + offset, value);
        }
        // Пока 10 с не прошли — ближайший замер на лету.
        assert_eq!(market.oi_at(T), Some(99_250.0));
        market.apply_oi_sample(T + 8_000, 99_230.0);
        market.apply_oi_sample(T + 13_000, 99_220.0);
        // Граница закреплена замером: он переживёт и вытеснение старых замеров.
        assert_eq!(market.oi_source(T), Some(OiSource::Sample));
        assert_eq!(market.oi_at(T), Some(99_250.0));
        let (change, _) = market
            .oi_change(Interval::M15, T - Q, false, T + 20_000)
            .expect("ΔOI");
        assert_eq!(change, 99_250.0 - 99_786.0);
        // Пришла точка Binance — она заменяет замер.
        market.apply_oi_points(&[(T, 99_237.0)]);
        assert_eq!(market.oi_source(T), Some(OiSource::Binance));
        let (change, _) = market
            .oi_change(Interval::M15, T - Q, false, T + 20_000)
            .expect("ΔOI");
        assert_eq!(change, 99_237.0 - 99_786.0);
    }

    #[test]
    fn a_sample_too_far_from_the_boundary_does_not_count() {
        let mut market = Market::default();
        market.apply_oi_sample(T - 11_000, 99_300.0);
        market.apply_oi_sample(T + 12_000, 99_200.0);
        assert_eq!(market.oi_at(T), None);
        assert_eq!(market.oi_source(T), None);
        // Без начала свечи ΔOI текущей неизвестен.
        assert_eq!(market.oi_change(Interval::M15, T, true, T + 20_000), None);
        assert_eq!(market.oi_now(), Some((T + 12_000, 99_200.0)));
    }

    #[test]
    fn late_samples_are_ignored() {
        let mut market = Market::default();
        market.apply_oi_sample(T + 5_000, 2.0);
        market.apply_oi_sample(T, 1.0);
        assert_eq!(market.oi_now(), Some((T + 5_000, 2.0)));
        market.apply_oi_sample(T + 5_000, 3.0);
        assert_eq!(market.oi_now(), Some((T + 5_000, 3.0)));
    }

    #[test]
    fn funding_of_a_past_candle_is_the_first_payout_after_its_start() {
        // Выплаты каждые 4 часа: 12:00, 16:00 и 20:00 UTC; время — с лишними миллисекундами.
        let mut market = Market::default();
        market.apply_funding(&[
            (T - 9 * HOUR_MS + 4, 0.000_003),
            (T - 5 * HOUR_MS + 1, 0.000_011),
            (T - HOUR_MS + 2, 0.0),
        ]);
        market.apply_mark(0.000_012_9, T + 3 * HOUR_MS);
        assert_eq!(market.funding_for(T - 10 * HOUR_MS), Some(0.000_003));
        assert_eq!(market.funding_for(T - 9 * HOUR_MS - 1), Some(0.000_003));
        // Свеча, начавшаяся ровно в момент выплаты, — уже следующая выплата.
        assert_eq!(market.funding_for(T - 9 * HOUR_MS), Some(0.000_011));
        assert_eq!(market.funding_for(T - 2 * HOUR_MS), Some(0.0));
        // После последней выплаты — текущая ставка.
        assert_eq!(market.funding_for(T - HOUR_MS), Some(0.000_012_9));
        assert_eq!(market.funding_for(T), Some(0.000_012_9));
        assert_eq!(market.funding_now(), Some(0.000_012_9));
    }

    #[test]
    fn a_payout_seen_in_the_stream_counts_until_the_official_rate_arrives() {
        let mut market = Market::default();
        market.apply_funding(&[(T - HOUR_MS, 0.0)]);
        market.apply_mark(0.000_020, T + 3 * HOUR_MS);
        market.apply_mark(0.000_025, T + 3 * HOUR_MS);
        // Выплата прошла: поток дал время следующей.
        market.apply_mark(0.000_001, T + 7 * HOUR_MS);
        assert_eq!(market.funding_for(T), Some(0.000_025));
        assert!(!market.has_official_payout(T + 3 * HOUR_MS));
        // Официальная ставка заменяет предварительную.
        market.apply_funding(&[(T - HOUR_MS, 0.0), (T + 3 * HOUR_MS + 3, 0.000_024)]);
        assert_eq!(market.funding_for(T), Some(0.000_024));
        assert!(market.has_official_payout(T + 3 * HOUR_MS));
        assert_eq!(market.funding_for(T + 4 * HOUR_MS), Some(0.000_001));
    }

    #[test]
    fn history_replaces_candles_and_keeps_the_band_deep_enough() {
        let mut market = Market::default();
        assert!(!market.is_loaded());
        let klines: Vec<Kline> = (0..60).map(|index| kline(T + index * Q, 1.0)).collect();
        market.load_history(History {
            klines: [vec![kline(T, 4.0)], klines, vec![kline(T, 2.0)]],
            premiums: [vec![(T, 0.0003)], vec![(T, 0.0004)], vec![(T, 0.0005)]],
            oi_points: vec![(T, 99_000.0)],
            funding: vec![(T - HOUR_MS, 0.0)],
            oi_sample: (T + 1_000, 99_001.0),
            premium_now: 0.00045,
        });
        assert!(market.is_loaded());
        assert_eq!(market.candle(Interval::M15, T), None, "старее 48 свечей");
        assert!(market.candle(Interval::M15, T + 59 * Q).is_some());
        assert_eq!(
            market.candle(Interval::H1, T).map(|kline| kline.close),
            Some(2.0)
        );
        assert_eq!(market.premium(Interval::H1, T), Some(0.0005));
        assert_eq!(market.premium(Interval::M5, T), Some(0.0003));
        assert_eq!(
            market.candle(Interval::M5, T).map(|kline| kline.close),
            Some(4.0)
        );
        assert_eq!(market.premium_now(), Some(0.00045));
        assert_eq!(market.oi_now(), Some((T + 1_000, 99_001.0)));
        assert_eq!(
            market.latest(Interval::M15).map(|kline| kline.open_ms),
            Some(T + 59 * Q)
        );
        market.apply_kline(Interval::H1, kline(T, 3.0));
        assert_eq!(
            market.candle(Interval::H1, T).map(|kline| kline.close),
            Some(3.0)
        );
    }
}
