//! Часы: время UTC для данных и местное «ЧЧ:ММ» для подписей свечей.

use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::core::format;
use crate::core::interval::{HOUR_MS, MINUTE_MS};

/// Миллисекунды от 1 января 1970 года по часам системы.
pub fn utc_now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i64,
        Err(before) => -(before.duration().as_millis() as i64), // часы стоят раньше 1970 года
    }
}

/// Миллисекунды UTC — в отсчёт FILETIME: интервалы по 100 нс от 1601 года, до 1970-го
/// 11 644 473 600 секунд.
fn ticks_of_utc_ms(ms: i64) -> Option<u64> {
    let ticks = ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?;
    u64::try_from(ticks).ok()
}

/// Местное время Windows (с её поясом и переходом на летнее время) для момента UTC.
fn local_system_time(ms: i64) -> Option<SYSTEMTIME> {
    let ticks = ticks_of_utc_ms(ms)?;
    let moment = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: указатели — на локальные структуры, живущие дольше вызовов.
    unsafe {
        FileTimeToSystemTime(&moment, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(local)
}

/// «ЧЧ:ММ» по местным часам для момента UTC. Система не перевела время (не бывает на живой
/// Windows) — время UTC: подпись хоть и без пояса, но не пустая.
pub fn local_clock(ms: i64) -> String {
    match local_system_time(ms) {
        Some(local) => format::clock(u32::from(local.wHour), u32::from(local.wMinute)),
        None => format::clock(
            (ms.rem_euclid(24 * HOUR_MS) / HOUR_MS) as u32,
            (ms.rem_euclid(HOUR_MS) / MINUTE_MS) as u32,
        ),
    }
}
