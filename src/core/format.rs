//! Форматы чисел полоски (ТЗ, «Форматы»): цена с разрядами, тысячи со знаком, проценты,
//! объём COMEX, время. Минус — U+2212.
//!
//! Округление — как `toFixed` в макете `design/strip.html`: к ближайшему по точному двоичному
//! значению числа, ровно посередине — от нуля. Так 0.85 (на деле 0.8499…) даёт 0.8,
//! а 0.25 (ровно середина) — 0.3.

/// Минус в числах полоски.
pub const MINUS: char = '\u{2212}';

/// По модулю меньше этого OI, ΔOI и дельта — «≈0».
pub const ABOUT_ZERO: f64 = 50.0;

/// Цифр после точки, которыми проверяется «ровно посередине».
const TIE_DIGITS: usize = 25;

/// Модуль `value` с `digits` знаками после точки.
pub fn fixed(value: f64, digits: usize) -> String {
    let value = value.abs();
    let exact = format!("{value:.precision$}", precision = digits + TIE_DIGITS);
    if let Some((whole, fraction)) = exact.split_once('.')
        && fraction.len() == digits + TIE_DIGITS
    {
        let (kept, rest) = fraction.split_at(digits);
        if rest.starts_with('5') && rest[1..].bytes().all(|digit| digit == b'0') {
            // Ровно середина: Rust округлил бы к чётному, макет — вверх по модулю.
            return round_up(whole, kept);
        }
    }
    format!("{value:.digits$}")
}

/// Десятичное число `whole.kept`, увеличенное на единицу последнего разряда.
fn round_up(whole: &str, kept: &str) -> String {
    let mut digits: Vec<u8> = whole.bytes().chain(kept.bytes()).collect();
    let mut carry = true;
    for digit in digits.iter_mut().rev() {
        if !carry {
            break;
        }
        if *digit == b'9' {
            *digit = b'0';
        } else {
            *digit += 1;
            carry = false;
        }
    }
    if carry {
        digits.insert(0, b'1');
    }
    let split = digits.len() - kept.len();
    let (integer, fraction) = digits.split_at(split);
    let integer = String::from_utf8_lossy(integer);
    if fraction.is_empty() {
        integer.into_owned()
    } else {
        format!("{integer}.{}", String::from_utf8_lossy(fraction))
    }
}

/// Со знаком всегда: «+0.04», «−3.5».
pub fn signed(value: f64, digits: usize) -> String {
    let sign = if value < 0.0 { MINUS } else { '+' };
    format!("{sign}{}", fixed(value, digits))
}

/// OI, ΔOI, дельта: тысячи с одним знаком и знаком всегда («+0.6k», «−3.5k»);
/// по модулю меньше 50 — «≈0».
pub fn thousands(value: f64) -> String {
    if value.abs() < ABOUT_ZERO {
        "≈0".to_owned()
    } else {
        format!("{}k", signed(value / 1000.0, 1))
    }
}

/// Цена: один знак, разряды через пробел — «3 695.1».
pub fn price(value: f64) -> String {
    let text = fixed(value, 1);
    let (whole, fraction) = text.split_once('.').unwrap_or((text.as_str(), "0"));
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3 + 4);
    if value < 0.0 {
        grouped.push(MINUS);
    }
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(' ');
        }
        grouped.push(digit);
    }
    format!("{grouped}.{fraction}")
}

/// Премия в процентах: два знака, знак всегда — «+0.04%».
pub fn premium(percent: f64) -> String {
    format!("{}%", signed(percent, 2))
}

/// Фандинг в процентах: три знака — «0.001%», с минусом, если ставка отрицательная.
pub fn funding(percent: f64) -> String {
    let body = format!("{}%", fixed(percent, 3));
    if percent < 0.0 {
        format!("{MINUS}{body}")
    } else {
        body
    }
}

/// Итог OI под полосой: «OI 99.2k».
pub fn open_interest(value: f64) -> String {
    let sign = if value < 0.0 {
        MINUS.to_string()
    } else {
        String::new()
    };
    format!("OI {sign}{}k", fixed(value / 1000.0, 1))
}

/// Объём окна COMEX в контрактах и его отношение к норме: «12.7k ×11.6».
pub fn comex(volume: f64, ratio: Option<f64>) -> String {
    let volume = fixed(volume / 1000.0, 1);
    match ratio {
        Some(ratio) => format!("{volume}k ×{}", fixed(ratio, 1)),
        None => format!("{volume}k ×—"),
    }
}

/// Время «ЧЧ:ММ».
pub fn clock(hour: u32, minute: u32) -> String {
    format!("{hour:02}:{minute:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_follows_the_exact_binary_value_and_ties_go_up() {
        // 0.85 в двоичном — 0.8499…: вниз, как toFixed.
        assert_eq!(fixed(0.85, 1), "0.8");
        // 0.25 и 1.25 — ровно середина: вверх по модулю (Rust сам дал бы 0.2 и 1.2).
        assert_eq!(fixed(0.25, 1), "0.3");
        assert_eq!(fixed(-1.25, 1), "1.3");
        assert_eq!(fixed(9.5, 0), "10");
        assert_eq!(fixed(99.95, 1), "100.0", "99.95 в двоичном чуть больше");
        assert_eq!(fixed(0.045, 2), "0.04", "0.045 в двоичном — 0.04499…");
        assert_eq!(fixed(0.00129, 3), "0.001");
        assert_eq!(fixed(0.0, 2), "0.00");
        assert_eq!(fixed(12.5, 0), "13");
        assert_eq!(fixed(0.125, 2), "0.13");
    }

    #[test]
    fn thousands_are_signed_with_a_true_minus() {
        assert_eq!(thousands(581.0), "+0.6k");
        assert_eq!(thousands(-549.0), "\u{2212}0.5k");
        assert_eq!(thousands(-3497.0), "−3.5k");
        assert_eq!(thousands(2655.0), "+2.7k");
        assert_eq!(thousands(850.0), "+0.8k");
        assert_eq!(thousands(250.0), "+0.3k");
        assert_eq!(thousands(50.0), "+0.1k");
        assert_eq!(thousands(-50.0), "−0.1k");
        assert_eq!(thousands(12_345.0), "+12.3k");
    }

    #[test]
    fn under_fifty_is_about_zero() {
        assert_eq!(thousands(49.99), "≈0");
        assert_eq!(thousands(-49.99), "≈0");
        assert_eq!(thousands(0.0), "≈0");
        assert_eq!(thousands(-0.0), "≈0");
    }

    #[test]
    fn price_groups_thousands_with_spaces() {
        assert_eq!(price(3695.1), "3 695.1");
        assert_eq!(price(3694.72), "3 694.7");
        assert_eq!(price(3697.4), "3 697.4");
        assert_eq!(price(999.96), "1 000.0");
        assert_eq!(price(12.0), "12.0");
        assert_eq!(price(1_234_567.25), "1 234 567.3");
    }

    #[test]
    fn percents() {
        assert_eq!(premium(0.045), "+0.04%");
        assert_eq!(premium(-0.056), "−0.06%");
        assert_eq!(premium(0.0), "+0.00%");
        assert_eq!(funding(0.00129), "0.001%");
        assert_eq!(funding(0.0), "0.000%");
        assert_eq!(funding(-0.0125), "−0.013%");
    }

    #[test]
    fn totals_comex_and_time() {
        assert_eq!(open_interest(99_237.0), "OI 99.2k");
        assert_eq!(open_interest(103_265.0), "OI 103.3k");
        assert_eq!(comex(12_733.0, Some(12_733.0 / 1102.0)), "12.7k ×11.6");
        assert_eq!(comex(21_924.0, Some(21_924.0 / 4564.0)), "21.9k ×4.8");
        assert_eq!(comex(1981.0, Some(1981.0 / 1102.0)), "2.0k ×1.8");
        assert_eq!(comex(615.0, None), "0.6k ×—");
        assert_eq!(clock(9, 5), "09:05");
        assert_eq!(clock(23, 0), "23:00");
    }
}
