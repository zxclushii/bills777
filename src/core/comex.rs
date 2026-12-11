//! Объём COMEX по окнам 5m/15m/1h: 5-минутные бары Yahoo — сами окна 5m, а для 15m и 1h они
//! складываются; готовность окна и «норма» — медиана тех же окон за последние 5 торговых дней
//! без пустых.
//!
//! Окно засчитывается, когда время последней цены Yahoo прошло его конец (как
//! `comex_quarter_volume`). Если торги по расписанию кончились раньше конца окна (перерыв
//! 17:00–18:00, выходные), окно готово сразу после конца: новых сделок в нём не будет,
//! а время последней цены Yahoo до открытия не сдвинется.

use std::collections::BTreeMap;

use super::interval::{Interval, MINUTE_MS};
use super::nytime;
use super::yahoo::Chart;

/// Данные Yahoo о COMEX и посчитанные по ним нормы.
#[derive(Clone, Debug, PartialEq)]
pub struct Comex {
    chart: Chart,
    /// Норма окна 5m, 15m и 1h (по `Interval::index`), контрактов; `None` — не по чему считать.
    normals: [Option<f64>; Interval::COUNT],
}

/// Последняя минута торгов перед перерывом: бар, в котором она лежит, Yahoo всё равно отдаст,
/// а время последней цены может отстать от закрытия на несколько секунд.
const CLOSE_SLACK_MS: i64 = MINUTE_MS;
/// Сколько торговых дней берётся для нормы.
const NORMAL_DAYS: usize = 5;

impl Comex {
    /// `now_ms` — когда получен ответ: по нему окна считаются готовыми для нормы.
    pub fn new(chart: Chart, now_ms: i64) -> Self {
        let mut comex = Self {
            chart,
            normals: [None; Interval::COUNT],
        };
        comex.normals = Interval::ALL.map(|interval| comex.median_normal(interval, now_ms));
        comex
    }

    /// Данные с заданными нормами — для снимка из макета, где известны только сами нормы.
    #[cfg(test)]
    pub fn with_normals(chart: Chart, normals: [Option<f64>; Interval::COUNT]) -> Self {
        Self { chart, normals }
    }

    /// Объём окна `[start, start + interval)` в контрактах.
    pub fn volume(&self, start: i64, interval: Interval) -> f64 {
        let end = start + interval.ms();
        let from = self.chart.bars.partition_point(|(bar, _)| *bar < start);
        self.chart.bars[from..]
            .iter()
            .take_while(|(bar, _)| *bar < end)
            .map(|(_, volume)| volume)
            .sum()
    }

    /// Окно закончилось и в нём больше ничего не прибавится.
    pub fn is_complete(&self, start: i64, interval: Interval, now_ms: i64) -> bool {
        let end = start + interval.ms();
        if self.chart.market_time_ms >= end {
            return true;
        }
        let uncovered_from = (self.chart.market_time_ms + CLOSE_SLACK_MS).max(start);
        now_ms >= end && !nytime::trading_between(uncovered_from, end)
    }

    /// Последнее готовое окно к моменту `now_ms` — его показывает текущая свеча: Yahoo
    /// отстаёт минут на 10, поэтому это обычно предыдущее окно.
    pub fn latest_complete(&self, interval: Interval, now_ms: i64) -> Option<i64> {
        let mut start = interval.open_of(now_ms);
        // Окна, кончившиеся до времени последней цены, готовы — дальше искать незачем.
        let floor = interval.open_of(self.chart.market_time_ms) - interval.ms();
        while start >= floor {
            if start + interval.ms() <= now_ms && self.is_complete(start, interval, now_ms) {
                return Some(start);
            }
            start -= interval.ms();
        }
        None
    }

    /// «Норма» окна: медиана непустых готовых окон за 5 торговых дней.
    pub fn normal(&self, interval: Interval) -> Option<f64> {
        self.normals[interval.index()]
    }

    fn median_normal(&self, interval: Interval, now_ms: i64) -> Option<f64> {
        let mut windows: BTreeMap<i64, f64> = BTreeMap::new();
        for (bar, volume) in &self.chart.bars {
            *windows.entry(interval.open_of(*bar)).or_default() += volume;
        }
        let mut days: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
        for (start, volume) in windows {
            if volume > 0.0 && self.is_complete(start, interval, now_ms) {
                days.entry(nytime::trading_day(start))
                    .or_default()
                    .push(volume);
            }
        }
        let mut volumes: Vec<f64> = days
            .into_values()
            .rev()
            .take(NORMAL_DAYS)
            .flatten()
            .collect();
        median(&mut volumes)
    }
}

/// Медиана; у чётного числа — среднее двух средних. Пусто — `None`.
pub fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) / 2.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::interval::{DAY_MS, HOUR_MS};
    use crate::core::nytime::days_from_civil;

    fn utc(month: u32, day: u32, hour: i64, minute: i64) -> i64 {
        days_from_civil(2026, month, day) * DAY_MS + hour * HOUR_MS + minute * MINUTE_MS
    }

    /// Бары каждые 5 минут с `from` до `to` (не включая) по `volume` контрактов.
    fn bars(from: i64, to: i64, volume: f64) -> Vec<(i64, f64)> {
        (0..)
            .map(|step| from + step * 5 * MINUTE_MS)
            .take_while(|start| *start < to)
            .map(|start| (start, volume))
            .collect()
    }

    #[test]
    fn five_minute_bars_add_up_into_windows() {
        let mut list = bars(utc(12, 10, 20, 0), utc(12, 10, 21, 0), 100.0);
        list[0].1 = 640.0;
        let chart = Chart {
            bars: list,
            market_time_ms: utc(12, 10, 21, 0),
        };
        let comex = Comex::new(chart, utc(12, 10, 21, 5));
        assert_eq!(comex.volume(utc(12, 10, 20, 0), Interval::M5), 640.0);
        assert_eq!(comex.volume(utc(12, 10, 20, 5), Interval::M5), 100.0);
        assert_eq!(
            comex.volume(utc(12, 10, 20, 0), Interval::M15),
            640.0 + 200.0
        );
        assert_eq!(comex.volume(utc(12, 10, 20, 45), Interval::M15), 300.0);
        assert_eq!(
            comex.volume(utc(12, 10, 20, 0), Interval::H1),
            640.0 + 1100.0
        );
        assert_eq!(comex.volume(utc(12, 10, 21, 0), Interval::M15), 0.0);
    }

    #[test]
    fn a_window_counts_only_after_yahoo_passed_its_end() {
        let chart = Chart {
            bars: bars(utc(12, 10, 20, 0), utc(12, 10, 21, 5), 100.0),
            // Yahoo отстаёт: последняя цена — 20:57.
            market_time_ms: utc(12, 10, 20, 57),
        };
        let now = utc(12, 10, 21, 7);
        let comex = Comex::new(chart, now);
        assert!(comex.is_complete(utc(12, 10, 20, 30), Interval::M15, now));
        assert!(!comex.is_complete(utc(12, 10, 20, 45), Interval::M15, now));
        assert!(!comex.is_complete(utc(12, 10, 20, 0), Interval::H1, now));
        // Окно 5m 20:50 кончилось до последней цены, 20:55 — ещё нет.
        assert!(comex.is_complete(utc(12, 10, 20, 50), Interval::M5, now));
        assert!(!comex.is_complete(utc(12, 10, 20, 55), Interval::M5, now));
        // Текущей свече — последнее готовое окно, незаконченное отбрасывается.
        assert_eq!(
            comex.latest_complete(Interval::M5, now),
            Some(utc(12, 10, 20, 50))
        );
        assert_eq!(
            comex.latest_complete(Interval::M15, now),
            Some(utc(12, 10, 20, 30))
        );
        assert_eq!(
            comex.latest_complete(Interval::H1, now),
            Some(utc(12, 10, 19, 0))
        );
    }

    #[test]
    fn break_windows_are_complete_and_empty() {
        // Четверг 10.12: перерыв 22:00–23:00 UTC. Последняя сделка за пару секунд до 22:00.
        let chart = Chart {
            bars: bars(utc(12, 10, 21, 0), utc(12, 10, 22, 0), 100.0),
            market_time_ms: utc(12, 10, 22, 0) - 2_000,
        };
        let now = utc(12, 10, 22, 20);
        let comex = Comex::new(chart, now);
        assert!(comex.is_complete(utc(12, 10, 21, 45), Interval::M15, now));
        assert!(comex.is_complete(utc(12, 10, 22, 0), Interval::M15, now));
        assert!(!comex.is_complete(utc(12, 10, 22, 15), Interval::M15, now));
        assert_eq!(comex.volume(utc(12, 10, 22, 0), Interval::M15), 0.0);
        assert_eq!(
            comex.latest_complete(Interval::M15, now),
            Some(utc(12, 10, 22, 0))
        );
        // После открытия в 23:00 окно 23:00 ждёт Yahoo, как обычно.
        assert!(!comex.is_complete(utc(12, 10, 23, 0), Interval::M15, utc(12, 10, 23, 20)));
    }

    #[test]
    fn normal_is_the_median_of_busy_windows_over_five_trading_days() {
        // Девять сессий с вечера воскресенья 29.11 по вечер среды 9.12 (вечер пятницы 4.12
        // и суббота — выходные). Сессия — 23:00–22:00 UTC (18:00–17:00 по Нью-Йорку),
        // у n-й сессии каждый бар — (n+1)·10 контрактов.
        let sessions = [
            (11, 29),
            (11, 30),
            (12, 1),
            (12, 2),
            (12, 3),
            (12, 6),
            (12, 7),
            (12, 8),
            (12, 9),
        ];
        let mut list = Vec::new();
        for (index, (month, day)) in sessions.iter().enumerate() {
            let open = utc(*month, *day, 23, 0);
            list.extend(bars(open, open + 23 * HOUR_MS, (index as f64 + 1.0) * 10.0));
        }
        let market_time = utc(12, 10, 22, 0);
        let comex = Comex::new(
            Chart {
                bars: list,
                market_time_ms: market_time,
            },
            market_time + 30 * MINUTE_MS,
        );
        // Последние 5 торговых дней — бары по 50, 60, 70, 80, 90; окон в каждом дне поровну,
        // медиана — средний день: 70 за 5 минут, 70 · 3 за 15 минут и 70 · 12 за час.
        assert_eq!(comex.normal(Interval::M5), Some(70.0));
        assert_eq!(comex.normal(Interval::M15), Some(210.0));
        assert_eq!(comex.normal(Interval::H1), Some(840.0));
    }

    #[test]
    fn empty_windows_and_weekends_do_not_drag_the_normal_down() {
        // Пятница 11.12 до 22:00 UTC, потом выходные; бары с нулевым объёмом — пустые окна.
        let mut list = bars(utc(12, 10, 23, 0), utc(12, 11, 22, 0), 100.0);
        list.extend(bars(utc(12, 11, 22, 0), utc(12, 13, 23, 0), 0.0));
        let comex = Comex::new(
            Chart {
                bars: list,
                market_time_ms: utc(12, 11, 22, 0),
            },
            utc(12, 13, 12, 0),
        );
        assert_eq!(comex.normal(Interval::M5), Some(100.0));
        assert_eq!(comex.normal(Interval::M15), Some(300.0));
        assert_eq!(comex.normal(Interval::H1), Some(1200.0));
        let empty = Comex::new(Chart::default(), 0);
        assert_eq!(empty.normal(Interval::M15), None);
    }

    #[test]
    fn median_of_odd_and_even_counts() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 3.0, 2.0]), Some(2.5));
    }
}
