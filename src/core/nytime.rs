//! Время Нью-Йорка без системных часовых поясов: расписание COMEX считается по нему.
//!
//! Летнее время в США — со второго воскресенья марта 2:00 местного (07:00 UTC) до первого
//! воскресенья ноября 2:00 местного (06:00 UTC): UTC−4 летом, UTC−5 зимой.
//!
//! COMEX закрыт с пятницы 17:00 до воскресенья 17:00 по Нью-Йорку и каждый день
//! в 17:00–18:00 (перерыв без объёма), как в `is_market_open`.

use super::interval::{DAY_MS, HOUR_MS, MINUTE_MS};

/// Дни от 1 января 1970 года до даты (григорианский календарь).
pub const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    // Алгоритм Говарда Хиннанта: год считается с марта, февраль — последний месяц.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = month as i64;
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Дата по дням от 1 января 1970 года: год, месяц, день.
pub const fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// День недели: 0 — воскресенье, 6 — суббота.
pub const fn weekday(days: i64) -> u32 {
    // 1 января 1970 года — четверг.
    (days + 4).rem_euclid(7) as u32
}

/// День `n`-го (с 1) воскресенья месяца — дни от 1970 года.
const fn nth_sunday(year: i64, month: u32, n: i64) -> i64 {
    let first = days_from_civil(year, month, 1);
    let to_sunday = (7 - weekday(first) as i64) % 7;
    first + to_sunday + (n - 1) * 7
}

/// Сдвиг Нью-Йорка от UTC в момент `utc_ms`, мс (отрицательный).
pub fn offset_ms(utc_ms: i64) -> i64 {
    let (year, _, _) = civil_from_days(utc_ms.div_euclid(DAY_MS));
    let summer_from = nth_sunday(year, 3, 2) * DAY_MS + 7 * HOUR_MS;
    let summer_until = nth_sunday(year, 11, 1) * DAY_MS + 6 * HOUR_MS;
    if (summer_from..summer_until).contains(&utc_ms) {
        -4 * HOUR_MS
    } else {
        -5 * HOUR_MS
    }
}

/// Момент по часам Нью-Йорка: день от 1970 года, день недели и минута суток.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewYork {
    pub days: i64,
    pub weekday: u32,
    pub minute_of_day: u32,
}

impl NewYork {
    pub fn at(utc_ms: i64) -> Self {
        let local = utc_ms + offset_ms(utc_ms);
        let days = local.div_euclid(DAY_MS);
        Self {
            days,
            weekday: weekday(days),
            minute_of_day: (local.rem_euclid(DAY_MS) / MINUTE_MS) as u32,
        }
    }
}

const FRIDAY: u32 = 5;
const SATURDAY: u32 = 6;
const SUNDAY: u32 = 0;
/// 17:00 и 18:00 в минутах суток.
const CLOSE: u32 = 17 * 60;
const REOPEN: u32 = 18 * 60;

/// Выходные COMEX: с пятницы 17:00 до воскресенья 17:00 по Нью-Йорку.
pub fn is_weekend(utc_ms: i64) -> bool {
    let ny = NewYork::at(utc_ms);
    match ny.weekday {
        FRIDAY => ny.minute_of_day >= CLOSE,
        SATURDAY => true,
        SUNDAY => ny.minute_of_day < CLOSE,
        _ => false,
    }
}

/// Идут ли торги COMEX: не выходные и не ежедневный перерыв 17:00–18:00.
pub fn is_market_open(utc_ms: i64) -> bool {
    if is_weekend(utc_ms) {
        return false;
    }
    let minute = NewYork::at(utc_ms).minute_of_day;
    !(CLOSE..REOPEN).contains(&minute)
}

/// Были ли торги хоть в какой-то момент промежутка `[from, to)`. Расписание меняется только
/// на целых минутах, поэтому хватает проверить начало и каждую целую минуту после него.
pub fn trading_between(from_ms: i64, to_ms: i64) -> bool {
    let mut moment = from_ms;
    while moment < to_ms {
        if is_market_open(moment) {
            return true;
        }
        moment = (moment.div_euclid(MINUTE_MS) + 1) * MINUTE_MS;
    }
    false
}

/// Торговый день COMEX, к которому относится момент: он начинается в 18:00 по Нью-Йорку
/// накануне, поэтому это дата Нью-Йорка через 6 часов после момента. Дни от 1970 года.
pub fn trading_day(utc_ms: i64) -> i64 {
    let shifted = utc_ms + 6 * HOUR_MS;
    (shifted + offset_ms(utc_ms)).div_euclid(DAY_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(year: i64, month: u32, day: u32, hour: i64, minute: i64) -> i64 {
        days_from_civil(year, month, day) * DAY_MS + hour * HOUR_MS + minute * MINUTE_MS
    }

    #[test]
    fn civil_dates_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 12, 10), 20_797);
        assert_eq!(civil_from_days(20_797), (2026, 12, 10));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        for days in [-800_000, -1, 0, 59, 60, 11_016, 20_797, 30_000] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
        // 10.12.2026 — четверг.
        assert_eq!(weekday(20_797), 4);
    }

    #[test]
    fn new_york_switches_to_summer_time_on_us_dates() {
        // 2026: с 8 марта 07:00 UTC до 1 ноября 06:00 UTC.
        assert_eq!(offset_ms(utc(2026, 3, 8, 6, 59)), -5 * HOUR_MS);
        assert_eq!(offset_ms(utc(2026, 3, 8, 7, 0)), -4 * HOUR_MS);
        assert_eq!(offset_ms(utc(2026, 11, 1, 5, 59)), -4 * HOUR_MS);
        assert_eq!(offset_ms(utc(2026, 11, 1, 6, 0)), -5 * HOUR_MS);
        // 2027: 14 марта и 7 ноября.
        assert_eq!(offset_ms(utc(2027, 3, 14, 7, 0)), -4 * HOUR_MS);
        assert_eq!(offset_ms(utc(2027, 11, 7, 6, 0)), -5 * HOUR_MS);
        assert_eq!(offset_ms(utc(2026, 12, 10, 21, 0)), -5 * HOUR_MS);
    }

    #[test]
    fn daily_break_and_weekend() {
        // Четверг 10.12.2026, зима: 17:00 по Нью-Йорку — 22:00 UTC.
        assert!(is_market_open(utc(2026, 12, 10, 21, 59)));
        assert!(!is_market_open(utc(2026, 12, 10, 22, 0)));
        assert!(!is_market_open(utc(2026, 12, 10, 22, 59)));
        assert!(is_market_open(utc(2026, 12, 10, 23, 0)));
        assert!(!is_weekend(utc(2026, 12, 10, 22, 30)));
        // Пятница 11.12 с 17:00 — выходные до воскресенья 13.12 17:00.
        assert!(is_market_open(utc(2026, 12, 11, 21, 59)));
        assert!(is_weekend(utc(2026, 12, 11, 22, 0)));
        assert!(is_weekend(utc(2026, 12, 12, 12, 0)));
        assert!(is_weekend(utc(2026, 12, 13, 21, 59)));
        assert!(!is_weekend(utc(2026, 12, 13, 22, 0)));
        // Воскресенье 17:00–18:00 — уже не выходные, но ещё перерыв.
        assert!(!is_market_open(utc(2026, 12, 13, 22, 30)));
        assert!(is_market_open(utc(2026, 12, 13, 23, 0)));
        // Летом всё на час раньше по UTC.
        assert!(!is_market_open(utc(2026, 7, 9, 21, 0)));
        assert!(is_market_open(utc(2026, 7, 9, 22, 0)));
    }

    #[test]
    fn trading_between_sees_any_open_minute() {
        assert!(trading_between(
            utc(2026, 12, 10, 21, 45),
            utc(2026, 12, 10, 22, 0)
        ));
        assert!(!trading_between(
            utc(2026, 12, 10, 22, 0),
            utc(2026, 12, 10, 23, 0)
        ));
        assert!(trading_between(
            utc(2026, 12, 10, 22, 30),
            utc(2026, 12, 10, 23, 1)
        ));
        assert!(!trading_between(
            utc(2026, 12, 10, 21, 0),
            utc(2026, 12, 10, 21, 0)
        ));
    }

    #[test]
    fn trading_day_starts_at_six_in_the_evening() {
        let thursday = days_from_civil(2026, 12, 10);
        // Среда 18:00 по Нью-Йорку (23:00 UTC) — уже торговый день четверга.
        assert_eq!(trading_day(utc(2026, 12, 9, 23, 0)), thursday);
        assert_eq!(trading_day(utc(2026, 12, 9, 22, 59)), thursday - 1);
        assert_eq!(trading_day(utc(2026, 12, 10, 21, 59)), thursday);
        assert_eq!(trading_day(utc(2026, 12, 10, 23, 0)), thursday + 1);
    }
}
