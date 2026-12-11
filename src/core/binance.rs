//! Разбор ответов Binance USDⓈ-M: REST и сообщения комбинированного потока.
//!
//! Сверено по документации Binance (USDⓈ-M Futures, декабрь 2026): свеча REST — массив
//! из 12 полей (время открытия, open, high, low, close, volume, время закрытия, quote volume,
//! число сделок, taker buy base, taker buy quote, ignore), числа — строками;
//! `premiumIndexKlines` — тот же массив; `openInterestHist` — объекты с `sumOpenInterest`
//! и `timestamp`; `openInterest` — объект с `openInterest` и `time`; `fundingRate` — объекты
//! с `fundingRate` и `fundingTime`; `fundingInfo` — только символы с особыми настройками,
//! у остальных интервал 8 часов. Поток: `kline` с `k.{t,o,c,v,V,x}`, `markPriceUpdate` с `r`
//! (ставка) и `T` (время следующей выплаты); комбинированный поток оборачивает сообщение
//! в `{"stream": …, "data": …}`.

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::Value;

use super::feed::SYMBOL;
use super::interval::{HOUR_MS, Interval};

/// Интервал фандинга, если символа нет в `fundingInfo`.
pub const DEFAULT_FUNDING_HOURS: u32 = 8;

/// Свеча: время открытия (мс UTC), цены, объёмы в XAU.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kline {
    pub open_ms: i64,
    pub open: f64,
    pub close: f64,
    /// Весь объём, XAU.
    pub volume: f64,
    /// Объём рыночных покупок (taker buy), XAU.
    pub taker_buy: f64,
}

impl Kline {
    /// Дельта = 2·V − v: рыночные покупки минус рыночные продажи, как `Kline.delta`
    /// в xau_snapshot.py.
    pub fn delta(&self) -> f64 {
        2.0 * self.taker_buy - self.volume
    }
}

/// Сообщение потока, нужное полоске.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StreamEvent {
    Kline(Interval, Kline),
    /// Текущая ставка фандинга (доля, не проценты) и время следующей выплаты.
    Mark {
        rate: f64,
        next_funding_ms: i64,
    },
}

/// Начало ответа — для сообщений об ошибке.
fn snippet(body: &str) -> String {
    const LIMIT: usize = 120;
    let trimmed = body.trim();
    match trimmed.char_indices().nth(LIMIT) {
        Some((end, _)) => format!("{}…", &trimmed[..end]),
        None => trimmed.to_owned(),
    }
}

/// JSON ответа; пустой ответ, не JSON и ошибка Binance (`{"code":…,"msg":…}`) — понятной ошибкой.
fn json(body: &str, what: &str) -> Result<Value> {
    if body.trim().is_empty() {
        bail!("{what}: empty response");
    }
    let value: Value = serde_json::from_str(body)
        .with_context(|| format!("{what}: not JSON: {}", snippet(body)))?;
    if let (Some(code), Some(message)) = (
        value.get("code").and_then(Value::as_i64),
        value.get("msg").and_then(Value::as_str),
    ) {
        bail!("{what}: Binance error {code}: {message}");
    }
    Ok(value)
}

fn array<'a>(value: &'a Value, what: &str, body: &str) -> Result<&'a Vec<Value>> {
    value
        .as_array()
        .ok_or_else(|| anyhow!("{what}: expected a JSON array, got: {}", snippet(body)))
}

/// Число из строки Binance («3695.10») или из числа JSON.
fn number(value: &Value, what: &str) -> Result<f64> {
    let parsed = match value {
        Value::String(text) => text.trim().parse::<f64>().ok(),
        Value::Number(number) => number.as_f64(),
        _ => None,
    };
    parsed
        .filter(|number| number.is_finite())
        .ok_or_else(|| anyhow!("{what}: not a number: {value}"))
}

fn integer(value: &Value, what: &str) -> Result<i64> {
    value
        .as_i64()
        .ok_or_else(|| anyhow!("{what}: not an integer: {value}"))
}

fn field<'a>(object: &'a Value, name: &str, what: &str) -> Result<&'a Value> {
    object.get(name).ok_or_else(|| {
        anyhow!(
            "{what}: no field `{name}` in {}",
            snippet(&object.to_string())
        )
    })
}

/// Свечи `/fapi/v1/klines`.
pub fn parse_klines(body: &str, what: &str) -> Result<Vec<Kline>> {
    let value = json(body, what)?;
    let rows = array(&value, what, body)?;
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let row_what = format!("{what}, row {index}");
            let cells = row
                .as_array()
                .filter(|cells| cells.len() >= 10)
                .ok_or_else(|| anyhow!("{row_what}: expected an array of 12 fields, got {row}"))?;
            Ok(Kline {
                open_ms: integer(&cells[0], &format!("{row_what}, open time"))?,
                open: number(&cells[1], &format!("{row_what}, open"))?,
                close: number(&cells[4], &format!("{row_what}, close"))?,
                volume: number(&cells[5], &format!("{row_what}, volume"))?,
                taker_buy: number(&cells[9], &format!("{row_what}, taker buy volume"))?,
            })
        })
        .collect()
}

/// Свечи премии `/fapi/v1/premiumIndexKlines`: время открытия и close (доля, не проценты).
pub fn parse_premium_klines(body: &str, what: &str) -> Result<Vec<(i64, f64)>> {
    let value = json(body, what)?;
    let rows = array(&value, what, body)?;
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let row_what = format!("{what}, row {index}");
            let cells = row
                .as_array()
                .filter(|cells| cells.len() >= 5)
                .ok_or_else(|| anyhow!("{row_what}: expected an array of 12 fields, got {row}"))?;
            Ok((
                integer(&cells[0], &format!("{row_what}, open time"))?,
                number(&cells[4], &format!("{row_what}, close"))?,
            ))
        })
        .collect()
}

/// Точки `/futures/data/openInterestHist`: момент и OI в XAU.
pub fn parse_open_interest_history(body: &str, what: &str) -> Result<Vec<(i64, f64)>> {
    let value = json(body, what)?;
    let rows = array(&value, what, body)?;
    rows.iter()
        .map(|row| {
            Ok((
                integer(field(row, "timestamp", what)?, what)?,
                number(field(row, "sumOpenInterest", what)?, what)?,
            ))
        })
        .collect()
}

/// Замер `/fapi/v1/openInterest`: момент и OI в XAU.
pub fn parse_open_interest(body: &str, what: &str) -> Result<(i64, f64)> {
    let value = json(body, what)?;
    if !value.is_object() {
        bail!("{what}: expected a JSON object, got: {}", snippet(body));
    }
    Ok((
        integer(field(&value, "time", what)?, what)?,
        number(field(&value, "openInterest", what)?, what)?,
    ))
}

/// История `/fapi/v1/fundingRate`: время выплаты и ставка (доля).
pub fn parse_funding_rates(body: &str, what: &str) -> Result<Vec<(i64, f64)>> {
    let value = json(body, what)?;
    let rows = array(&value, what, body)?;
    rows.iter()
        .map(|row| {
            Ok((
                integer(field(row, "fundingTime", what)?, what)?,
                number(field(row, "fundingRate", what)?, what)?,
            ))
        })
        .collect()
}

/// Интервал фандинга XAUUSDT в часах из `/fapi/v1/fundingInfo`; символа там нет — 8 часов.
pub fn parse_funding_interval(body: &str, what: &str) -> Result<u32> {
    let value = json(body, what)?;
    let rows = array(&value, what, body)?;
    let Some(row) = rows
        .iter()
        .find(|row| row.get("symbol").and_then(Value::as_str) == Some(SYMBOL))
    else {
        return Ok(DEFAULT_FUNDING_HOURS);
    };
    let hours = integer(field(row, "fundingIntervalHours", what)?, what)?;
    u32::try_from(hours)
        .ok()
        .filter(|hours| (1..=24).contains(hours))
        .ok_or_else(|| anyhow!("{what}: odd funding interval {hours} h"))
}

/// Интервал фандинга в мс.
pub fn funding_interval_ms(hours: u32) -> i64 {
    i64::from(hours) * HOUR_MS
}

#[derive(Deserialize)]
struct StreamKline {
    #[serde(rename = "t")]
    open_ms: i64,
    #[serde(rename = "i")]
    interval: String,
    #[serde(rename = "o")]
    open: String,
    #[serde(rename = "c")]
    close: String,
    #[serde(rename = "v")]
    volume: String,
    #[serde(rename = "V")]
    taker_buy: String,
}

/// Сообщение потока; `Ok(None)` — понятное, но полоске не нужное (служебный ответ, другое событие).
pub fn parse_stream(text: &str) -> Result<Option<StreamEvent>> {
    let what = "stream message";
    let value = json(text, what)?;
    // Комбинированный поток оборачивает сообщение; на всякий случай понимаем и голое.
    let data = match value.get("data") {
        Some(data) if value.get("stream").is_some() => data,
        _ => &value,
    };
    let Some(event) = data.get("e").and_then(Value::as_str) else {
        return Ok(None); // ответ на служебный запрос: `{"result":null,"id":1}`
    };
    if event != "kline" && event != "markPriceUpdate" {
        return Ok(None);
    }
    let symbol = field(data, "s", what)?.as_str().unwrap_or_default();
    if symbol != SYMBOL {
        bail!("{what}: unexpected symbol {symbol:?} in {}", snippet(text));
    }
    if event == "kline" {
        let kline: StreamKline = serde_json::from_value(field(data, "k", what)?.clone())
            .with_context(|| format!("{what}: kline without its fields: {}", snippet(text)))?;
        let interval = Interval::from_binance(&kline.interval)
            .ok_or_else(|| anyhow!("{what}: unexpected interval {:?}", kline.interval))?;
        let parse = |text: &str, name: &str| {
            text.trim()
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .ok_or_else(|| anyhow!("{what}: kline {name} is not a number: {text:?}"))
        };
        return Ok(Some(StreamEvent::Kline(
            interval,
            Kline {
                open_ms: kline.open_ms,
                open: parse(&kline.open, "open")?,
                close: parse(&kline.close, "close")?,
                volume: parse(&kline.volume, "volume")?,
                taker_buy: parse(&kline.taker_buy, "taker buy volume")?,
            },
        )));
    }
    Ok(Some(StreamEvent::Mark {
        rate: number(field(data, "r", what)?, &format!("{what}, funding rate"))?,
        next_funding_ms: integer(
            field(data, "T", what)?,
            &format!("{what}, next funding time"),
        )?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Строка свечи в виде, описанном документацией: числа строками, 12 полей.
    const KLINES: &str = r#"[[1796935500000,"3697.40","3699.00","3694.10","3695.10","1234.567",1796936399999,"4563210.5",5321,"600.250","2218765.1","0"],[1796936400000,"3695.10","3696.00","3694.00","3694.72","12.5",1796937299999,"46185.0",88,"4.0","14780.1","0"]]"#;

    #[test]
    fn rest_klines() {
        let klines = parse_klines(KLINES, "klines 15m").expect("klines");
        assert_eq!(klines.len(), 2);
        assert_eq!(klines[0].open_ms, 1_796_935_500_000);
        assert_eq!(klines[0].open, 3697.4);
        assert_eq!(klines[0].close, 3695.1);
        assert_eq!(klines[0].volume, 1234.567);
        assert_eq!(klines[0].taker_buy, 600.25);
        assert!((klines[0].delta() - (2.0 * 600.25 - 1234.567)).abs() < 1e-9);
        assert_eq!(klines[1].close, 3694.72);
    }

    #[test]
    fn empty_and_foreign_responses_are_clear_errors() {
        let error = |result: Result<Vec<Kline>>| format!("{:#}", result.expect_err("ошибка"));
        assert!(error(parse_klines("", "klines 15m")).contains("klines 15m: empty response"));
        assert!(error(parse_klines("<html>451</html>", "klines 15m")).contains("not JSON"));
        let binance = error(parse_klines(
            r#"{"code":-1121,"msg":"Invalid symbol."}"#,
            "klines 1h",
        ));
        assert!(
            binance.contains("klines 1h: Binance error -1121: Invalid symbol."),
            "{binance}"
        );
        assert!(error(parse_klines(r#"{"a":1}"#, "klines 1h")).contains("expected a JSON array"));
        assert!(error(parse_klines(r#"[[1,"2"]]"#, "klines 1h")).contains("row 0"));
        let bad = error(parse_klines(
            r#"[[1,"x","1","1","1","1",2,"1",1,"1","1","0"]]"#,
            "klines 1h",
        ));
        assert!(bad.contains("row 0, open: not a number"), "{bad}");
        assert!(parse_klines("[]", "klines 15m").expect("пусто").is_empty());
    }

    #[test]
    fn premium_klines_take_the_close() {
        let body = r#"[[1796936400000,"0.00041","0.0006","0.0003","0.00045","0",1796937299999,"0",12,"0","0","0"]]"#;
        assert_eq!(
            parse_premium_klines(body, "premium 1m").expect("премия"),
            [(1_796_936_400_000, 0.00045)]
        );
        assert!(parse_premium_klines("null", "premium 1m").is_err());
    }

    #[test]
    fn open_interest_history_and_sample() {
        let body = r#"[{"symbol":"XAUUSDT","sumOpenInterest":"99786.123","sumOpenInterestValue":"368812345.1","CMCCirculatingSupply":"0","timestamp":1796935500000}]"#;
        assert_eq!(
            parse_open_interest_history(body, "openInterestHist 15m").expect("история"),
            [(1_796_935_500_000, 99_786.123)]
        );
        let sample = r#"{"openInterest":"99237.509","symbol":"XAUUSDT","time":1796936437011}"#;
        assert_eq!(
            parse_open_interest(sample, "openInterest").expect("замер"),
            (1_796_936_437_011, 99_237.509)
        );
        let missing = format!(
            "{:#}",
            parse_open_interest(r#"{"symbol":"XAUUSDT"}"#, "openInterest").expect_err("ошибка")
        );
        assert!(missing.contains("no field `time`"), "{missing}");
        assert!(parse_open_interest("[]", "openInterest").is_err());
    }

    #[test]
    fn funding_history_and_interval() {
        let body = r#"[{"symbol":"XAUUSDT","fundingRate":"0.00000300","fundingTime":1796860800004,"markPrice":"3826.8"},{"symbol":"XAUUSDT","fundingRate":"-0.00001100","fundingTime":1796875200001,"markPrice":"3786.0"}]"#;
        assert_eq!(
            parse_funding_rates(body, "fundingRate").expect("фандинг"),
            [
                (1_796_860_800_004, 0.000003),
                (1_796_875_200_001, -0.000011)
            ]
        );
        let info = r#"[{"symbol":"BTCUSDT","adjustedFundingRateCap":"0.02","adjustedFundingRateFloor":"-0.02","fundingIntervalHours":8,"disclaimer":false},{"symbol":"XAUUSDT","adjustedFundingRateCap":"0.02","adjustedFundingRateFloor":"-0.02","fundingIntervalHours":4,"disclaimer":false}]"#;
        assert_eq!(
            parse_funding_interval(info, "fundingInfo").expect("интервал"),
            4
        );
        assert_eq!(
            parse_funding_interval("[]", "fundingInfo").expect("по умолчанию"),
            DEFAULT_FUNDING_HOURS
        );
        assert!(parse_funding_interval("", "fundingInfo").is_err());
        assert_eq!(funding_interval_ms(4), 4 * HOUR_MS);
    }

    #[test]
    fn stream_kline_wrapped_and_bare() {
        let wrapped = r#"{"stream":"xauusdt@kline_15m","data":{"e":"kline","E":1796936437123,"s":"XAUUSDT","k":{"t":1796936400000,"T":1796937299999,"s":"XAUUSDT","i":"15m","f":1,"L":2,"o":"3697.40","c":"3695.10","h":"3699.00","l":"3694.10","v":"1234.567","n":321,"x":false,"q":"4563210.5","V":"600.250","Q":"2218765.1","B":"0"}}}"#;
        let Some(StreamEvent::Kline(interval, kline)) = parse_stream(wrapped).expect("свеча")
        else {
            panic!("ждали свечу");
        };
        assert_eq!(interval, Interval::M15);
        assert_eq!(kline.open_ms, 1_796_936_400_000);
        assert_eq!((kline.open, kline.close), (3697.4, 3695.1));
        assert_eq!((kline.volume, kline.taker_buy), (1234.567, 600.25));

        let bare = r#"{"e":"kline","E":1,"s":"XAUUSDT","k":{"t":1796932800000,"i":"1h","o":"1","c":"2","v":"3","V":"1","x":true}}"#;
        assert!(matches!(
            parse_stream(bare).expect("свеча"),
            Some(StreamEvent::Kline(Interval::H1, _))
        ));
        let five = r#"{"stream":"xauusdt@kline_5m","data":{"e":"kline","E":1,"s":"XAUUSDT","k":{"t":1796936700000,"i":"5m","o":"3696.0","c":"3695.1","v":"80.5","V":"30.25","x":false}}}"#;
        assert!(matches!(
            parse_stream(five).expect("свеча 5m"),
            Some(StreamEvent::Kline(
                Interval::M5,
                Kline {
                    open_ms: 1_796_936_700_000,
                    ..
                }
            ))
        ));
    }

    #[test]
    fn stream_mark_price() {
        let mark = r#"{"stream":"xauusdt@markPrice@1s","data":{"e":"markPriceUpdate","E":1796936437000,"s":"XAUUSDT","p":"3694.70","ap":"3694.9","P":"3695.0","i":"3693.1","r":"0.00001290","T":1796947200000}}"#;
        assert_eq!(
            parse_stream(mark).expect("mark"),
            Some(StreamEvent::Mark {
                rate: 0.0000129,
                next_funding_ms: 1_796_947_200_000
            })
        );
    }

    #[test]
    fn stream_noise_and_garbage() {
        assert_eq!(
            parse_stream(r#"{"result":null,"id":1}"#).expect("служебное"),
            None
        );
        assert_eq!(
            parse_stream(r#"{"stream":"x","data":{"e":"aggTrade","s":"XAUUSDT"}}"#)
                .expect("чужое событие"),
            None
        );
        assert!(parse_stream("").is_err());
        assert!(parse_stream("не json").is_err());
        let other = format!(
            "{:#}",
            parse_stream(r#"{"e":"markPriceUpdate","s":"BTCUSDT","r":"0","T":1}"#)
                .expect_err("чужой символ")
        );
        assert!(other.contains("unexpected symbol"), "{other}");
        let broken = format!(
            "{:#}",
            parse_stream(r#"{"e":"kline","s":"XAUUSDT","k":{"t":1,"i":"15m","o":"1"}}"#)
                .expect_err("без полей")
        );
        assert!(broken.contains("kline without its fields"), "{broken}");
        assert!(
            parse_stream(r#"{"e":"kline","s":"XAUUSDT","k":{"t":1,"i":"30m","o":"1","c":"1","v":"1","V":"1"}}"#)
                .is_err()
        );
        assert!(parse_stream(r#"{"e":"markPriceUpdate","s":"XAUUSDT","r":"abc","T":1}"#).is_err());
    }
}
