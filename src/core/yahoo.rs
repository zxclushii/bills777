//! Разбор графика Yahoo `v8/finance/chart/GC=F?interval=5m&range=10d`: 5-минутные бары
//! фьючерса на золото COMEX и время последней цены.
//!
//! Ответ: `chart.result[0]` с `meta.regularMarketTime` (секунды UTC), `timestamp[]` (начало
//! бара, секунды) и `indicators.quote[0].volume[]` (контракты по 100 унций, бывает `null`);
//! ошибка — `chart.error` с `code` и `description`.

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

/// Длина бара Yahoo, мс.
pub const BAR_MS: i64 = 5 * 60_000;

/// Что Yahoo сказал о COMEX: бары с объёмом и время последней цены.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chart {
    /// Начало бара (мс UTC) и объём в контрактах, по возрастанию времени.
    pub bars: Vec<(i64, f64)>,
    /// Время последней цены Yahoo, мс UTC.
    pub market_time_ms: i64,
}

#[derive(Deserialize)]
struct Response {
    chart: Option<ChartBody>,
}

#[derive(Deserialize)]
struct ChartBody {
    result: Option<Vec<ResultBody>>,
    error: Option<ErrorBody>,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: Option<String>,
    description: Option<String>,
}

#[derive(Deserialize)]
struct ResultBody {
    meta: Meta,
    timestamp: Option<Vec<i64>>,
    indicators: Indicators,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    regular_market_time: Option<i64>,
}

#[derive(Deserialize)]
struct Indicators {
    quote: Vec<Quote>,
}

#[derive(Deserialize)]
struct Quote {
    volume: Option<Vec<Option<f64>>>,
}

fn snippet(body: &str) -> String {
    let trimmed = body.trim();
    match trimmed.char_indices().nth(120) {
        Some((end, _)) => format!("{}…", &trimmed[..end]),
        None => trimmed.to_owned(),
    }
}

/// Разбирает ответ Yahoo. Бары без объёма пропускаются; бары не на 5-минутной сетке —
/// тоже: так Yahoo иногда отдаёт последнюю цену отдельной строкой, и её объём задвоил бы окно.
pub fn parse_chart(body: &str) -> Result<Chart> {
    let what = "Yahoo chart GC=F";
    if body.trim().is_empty() {
        bail!("{what}: empty response");
    }
    let response: Response = serde_json::from_str(body)
        .with_context(|| format!("{what}: unexpected answer: {}", snippet(body)))?;
    let chart = response
        .chart
        .ok_or_else(|| anyhow!("{what}: no `chart` in {}", snippet(body)))?;
    if let Some(error) = chart.error {
        bail!(
            "{what}: Yahoo error {}: {}",
            error.code.unwrap_or_default(),
            error.description.unwrap_or_default()
        );
    }
    let result = chart
        .result
        .and_then(|results| results.into_iter().next())
        .ok_or_else(|| anyhow!("{what}: empty result in {}", snippet(body)))?;
    let market_time = result
        .meta
        .regular_market_time
        .ok_or_else(|| anyhow!("{what}: no regularMarketTime"))?;
    let timestamps = result.timestamp.unwrap_or_default();
    let volumes = result
        .indicators
        .quote
        .into_iter()
        .next()
        .and_then(|quote| quote.volume)
        .unwrap_or_default();
    if volumes.len() != timestamps.len() {
        bail!(
            "{what}: {} timestamps but {} volumes",
            timestamps.len(),
            volumes.len()
        );
    }
    let mut bars: Vec<(i64, f64)> = timestamps
        .into_iter()
        .zip(volumes)
        .filter_map(|(seconds, volume)| {
            let start = seconds.checked_mul(1000)?;
            let volume = volume.filter(|volume| volume.is_finite() && *volume >= 0.0)?;
            (start.rem_euclid(BAR_MS) == 0).then_some((start, volume))
        })
        .collect();
    bars.sort_by_key(|(start, _)| *start);
    // Один бар на время: если Yahoo повторил строку, верна последняя.
    bars.dedup_by(|later, earlier| {
        let same = later.0 == earlier.0;
        if same {
            earlier.1 = later.1;
        }
        same
    });
    Ok(Chart {
        bars,
        market_time_ms: market_time
            .checked_mul(1000)
            .ok_or_else(|| anyhow!("{what}: odd regularMarketTime {market_time}"))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_with_volume_on_the_five_minute_grid() {
        let body = r#"{"chart":{"result":[{"meta":{"currency":"USD","symbol":"GC=F","exchangeName":"CMX","regularMarketTime":1796936100,"gmtoffset":-18000,"timezone":"EST"},"timestamp":[1796935500,1796935800,1796936100,1796936117],"indicators":{"quote":[{"open":[1,1,1,1],"volume":[640,null,712,15]}]}}],"error":null}}"#;
        let chart = parse_chart(body).expect("график");
        assert_eq!(chart.market_time_ms, 1_796_936_100_000);
        assert_eq!(
            chart.bars,
            [(1_796_935_500_000, 640.0), (1_796_936_100_000, 712.0)]
        );
    }

    #[test]
    fn errors_say_what_went_wrong() {
        let error = |body: &str| format!("{:#}", parse_chart(body).expect_err("ошибка"));
        assert!(error("").contains("empty response"));
        assert!(error("Too Many Requests").contains("unexpected answer"));
        let yahoo = error(
            r#"{"chart":{"result":null,"error":{"code":"Not Found","description":"No data found, symbol may be delisted"}}}"#,
        );
        assert!(
            yahoo.contains("Yahoo error Not Found: No data found"),
            "{yahoo}"
        );
        assert!(error(r#"{"chart":{"result":[],"error":null}}"#).contains("empty result"));
        assert!(error(r#"{"finance":{"error":{}}}"#).contains("no `chart`"));
        assert!(
            error(r#"{"chart":{"result":[{"meta":{},"indicators":{"quote":[{}]}}],"error":null}}"#)
                .contains("no regularMarketTime")
        );
        assert!(
            error(r#"{"chart":{"result":[{"meta":{"regularMarketTime":1},"timestamp":[300,600],"indicators":{"quote":[{"volume":[1]}]}}],"error":null}}"#)
                .contains("2 timestamps but 1 volumes")
        );
    }

    #[test]
    fn a_quiet_market_is_not_an_error() {
        // Выходные: баров нет, время последней цены — пятница.
        let body = r#"{"chart":{"result":[{"meta":{"regularMarketTime":1797112800},"indicators":{"quote":[{}]}}],"error":null}}"#;
        let chart = parse_chart(body).expect("пустой график");
        assert!(chart.bars.is_empty());
        assert_eq!(chart.market_time_ms, 1_797_112_800_000);
    }
}
