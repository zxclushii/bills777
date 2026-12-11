//! Что показывает полоска: строки, тона и лента, посчитанные из данных (ТЗ, разделы 1–7).
//! Новый вид сравнивается с прошлым, и перерисовка идёт, только когда он изменился: в простое
//! полоска не тратит процессор.

use super::binance::Kline;
use super::comex::Comex;
use super::feed::{FeedState, seconds_left};
use super::format;
use super::interval::Interval;
use super::market::Market;
use super::nytime;

/// Нет значения.
const DASH: &str = "—";
/// Значение ещё не пришло.
const WAIT: &str = "…";
/// Бар с самым большим ΔOI в ленте, пункты.
pub const BAR_MAX: u8 = 14;

/// Пороги вердикта и звёзд, проценты (ТЗ, раздел 4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thresholds {
    /// «Цена стоит» для 5m, 15m и 1h (по `Interval::index`): изменение по модулю меньше этого.
    pub flat_price_pct: [f64; Interval::COUNT],
    /// «OI стоит»: ΔOI по модулю меньше этой доли от OI.
    pub flat_oi_pct: f64,
    pub chase_premium_long_pct: f64,
    pub chase_premium_short_pct: f64,
    /// Фандинг не ниже этого — гонятся за лонгом, не выше минус этого — за шортом.
    pub chase_funding_pct: f64,
    /// «Крупные в деле»: объём COMEX к обычному не меньше этого.
    pub comex_big_ratio: f64,
}

/// Куда сходила цена за свечу.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trend {
    Up,
    Down,
    Flat,
}

impl Trend {
    pub fn arrow(self) -> char {
        match self {
            Self::Up => '↑',
            Self::Down => '↓',
            Self::Flat => '→',
        }
    }
}

/// Изменение цены свечи от открытия, %.
pub fn price_change_pct(kline: &Kline) -> f64 {
    if kline.open > 0.0 {
        (kline.close - kline.open) / kline.open * 100.0
    } else {
        0.0
    }
}

/// По модулю меньше порога — цена стоит.
pub fn price_trend(change_pct: f64, flat_pct: f64) -> Trend {
    if change_pct.abs() < flat_pct {
        Trend::Flat
    } else if change_pct > 0.0 {
        Trend::Up
    } else {
        Trend::Down
    }
}

/// Вердикт — первое подходящее правило сверху вниз (ТЗ, раздел 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// 1. OI стоит.
    OiFlat,
    /// 2. Цена стоит, OI растёт, дельта < 0: продавцы бьют рынком в лимитных покупателей.
    ShortsIntoBids,
    /// 3. Цена стоит, OI растёт, дельта ≥ 0.
    LongsIntoOffers,
    /// 4. Цена стоит, OI падает.
    Closing,
    /// 5. Цена ↑, OI ↑.
    NewLongs,
    /// 6. Цена ↓, OI ↑.
    NewShorts,
    /// 7. Цена ↑, OI ↓.
    ShortsCovering,
    /// 8. Цена ↓, OI ↓.
    LongsExiting,
}

impl Verdict {
    pub fn text(self) -> &'static str {
        match self {
            Self::OiFlat => "OI стоит",
            Self::ShortsIntoBids => "шорты в лимитки",
            Self::LongsIntoOffers => "лонги в лимитки",
            Self::Closing => "закрывают позиции",
            Self::NewLongs => "новые лонги",
            Self::NewShorts => "новые шорты",
            Self::ShortsCovering => "закрываются шорты",
            Self::LongsExiting => "выходят лонги",
        }
    }

    /// Вердикт решила дельта (правила 2 и 3) — у неё звезда.
    pub fn by_delta(self) -> bool {
        matches!(self, Self::ShortsIntoBids | Self::LongsIntoOffers)
    }
}

/// Свеча глазами вердикта.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub price_change_pct: f64,
    pub oi_change: f64,
    /// OI на конце свечи: от него считается «OI стоит».
    pub oi_end: f64,
    pub delta: f64,
}

pub fn verdict(reading: &Reading, flat_price_pct: f64, flat_oi_pct: f64) -> Verdict {
    if reading.oi_change.abs() < reading.oi_end * flat_oi_pct / 100.0 {
        return Verdict::OiFlat;
    }
    let oi_up = reading.oi_change > 0.0;
    match price_trend(reading.price_change_pct, flat_price_pct) {
        Trend::Flat if oi_up => {
            if reading.delta < 0.0 {
                Verdict::ShortsIntoBids
            } else {
                Verdict::LongsIntoOffers
            }
        }
        Trend::Flat => Verdict::Closing,
        Trend::Up if oi_up => Verdict::NewLongs,
        Trend::Up => Verdict::ShortsCovering,
        Trend::Down if oi_up => Verdict::NewShorts,
        Trend::Down => Verdict::LongsExiting,
    }
}

/// Доплачивает ли толпа за позицию.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chase {
    Long,
    Short,
    Nobody,
}

impl Chase {
    fn word(self) -> &'static str {
        match self {
            Self::Long => "гонятся за лонгом",
            Self::Short => "гонятся за шортом",
            Self::Nobody => "никто не гонится",
        }
    }
}

/// Премия и фандинг в процентах; фандинг неизвестен — решает одна премия.
pub fn chase(premium_pct: f64, funding_pct: Option<f64>, thresholds: &Thresholds) -> Chase {
    let funding = |test: fn(f64, f64) -> bool| {
        funding_pct.is_some_and(|funding| test(funding, thresholds.chase_funding_pct))
    };
    if premium_pct >= thresholds.chase_premium_long_pct || funding(|f, limit| f >= limit) {
        Chase::Long
    } else if premium_pct <= thresholds.chase_premium_short_pct || funding(|f, limit| f <= -limit) {
        Chase::Short
    } else {
        Chase::Nobody
    }
}

/// Звезда у премии: гонятся в любую сторону или цена растёт без жадных покупателей.
fn premium_star(chase: Chase, trend: Trend) -> bool {
    chase != Chase::Nobody || trend == Trend::Up
}

/// Фон плашки вердикта.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerdictTone {
    /// Текущая свеча: светлая.
    Current,
    /// Прошлая свеча под курсором: серая.
    Past,
    /// Загрузка или нет связи: тёмная.
    Muted,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VerdictPlate {
    pub text: String,
    /// Строка под вердиктом; пусто — её нет.
    pub why: String,
    pub tone: VerdictTone,
}

impl VerdictPlate {
    fn muted(text: &str, why: String) -> Self {
        Self {
            text: text.to_owned(),
            why,
            tone: VerdictTone::Muted,
        }
    }
}

/// Плашка верхнего ряда: подпись, цифры и третья строка — слово, а у XAU строка OI.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plate {
    pub caption: String,
    pub number: String,
    /// Цифр ещё нет: число серым.
    pub waiting: bool,
    pub note: String,
    /// Слово белое и со звездой.
    pub marked: bool,
}

/// Что сделала цена за свечу бара.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarTone {
    Rise,
    Fall,
    Flat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    /// Пункты, 1..=14.
    pub height: u8,
    /// OI вырос: бар над нулевой линией.
    pub up: bool,
    pub tone: BarTone,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Band {
    /// Слоты слева направо, последний — текущая свеча; без ΔOI — пустой. Нет слотов —
    /// истории ещё нет, видна только нулевая линия.
    pub slots: Vec<Option<Bar>>,
    /// Прошлая свеча под курсором.
    pub hovered: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub interval: Interval,
    pub verdict: VerdictPlate,
    /// Связи нет: всё, кроме вердикта и переключателя, приглушено.
    pub dim: bool,
    pub xau: Plate,
    pub delta: Plate,
    pub premium: Plate,
    pub comex: Plate,
    pub band: Band,
    /// Итог: текущий OI и его изменение за ленту.
    pub total: [String; 2],
}

/// Всё, из чего строится вид.
pub struct Inputs<'a> {
    pub market: &'a Market,
    /// Данные Yahoo о COMEX; `None` — ответа ещё не было.
    pub comex: Option<&'a Comex>,
    /// Yahoo давно не отвечает.
    pub yahoo_silent: bool,
    pub feed: FeedState,
    pub thresholds: &'a Thresholds,
    pub interval: Interval,
    /// Слот ленты под курсором.
    pub hover: Option<usize>,
    pub now_ms: i64,
    /// Местное время Windows «ЧЧ:ММ» для момента UTC.
    pub clock: &'a dyn Fn(i64) -> String,
}

/// Свеча ленты: данные Binance и ΔOI с OI на конце.
#[derive(Clone, Copy)]
struct Candle {
    open_ms: i64,
    kline: Kline,
    oi: Option<(f64, f64)>,
}

pub fn build(inputs: &Inputs) -> View {
    let interval = inputs.interval;
    let market = inputs.market;
    let current = market
        .is_loaded()
        .then(|| market.latest(interval))
        .flatten();
    let Some(current) = current else {
        return loading(inputs);
    };

    let count = interval.bars();
    let first_open = current.open_ms - (count as i64 - 1) * interval.ms();
    let candles: Vec<Option<Candle>> = (0..count)
        .map(|index| {
            let open_ms = first_open + index as i64 * interval.ms();
            let is_current = index + 1 == count;
            market.candle(interval, open_ms).map(|kline| Candle {
                open_ms,
                kline,
                oi: market.oi_change(interval, open_ms, is_current, inputs.now_ms),
            })
        })
        .collect();
    let flat_price = inputs.thresholds.flat_price_pct[interval.index()];
    let slots = band(&candles, flat_price);

    // Под курсором прошлая свеча с баром — показываем её; текущая или пустой слот — текущую.
    let hovered = inputs
        .hover
        .filter(|index| index + 1 < count)
        .and_then(|index| {
            candles
                .get(index)
                .copied()
                .flatten()
                .filter(|candle| candle.oi.is_some())
                .map(|candle| (index, candle))
        });
    let (shown, past) = match hovered {
        Some((_, candle)) => (candle, true),
        None => (
            Candle {
                open_ms: current.open_ms,
                kline: current,
                oi: market.oi_change(interval, current.open_ms, true, inputs.now_ms),
            },
            false,
        ),
    };

    let trend = price_trend(price_change_pct(&shown.kline), flat_price);
    let decision = shown.oi.map(|(change, end)| {
        verdict(
            &Reading {
                price_change_pct: price_change_pct(&shown.kline),
                oi_change: change,
                oi_end: end,
                delta: shown.kline.delta(),
            },
            flat_price,
            inputs.thresholds.flat_oi_pct,
        )
    });
    let verdict_plate =
        feed_verdict(inputs.feed, inputs.now_ms).unwrap_or_else(|| match decision {
            Some(verdict) => VerdictPlate {
                text: verdict.text().to_owned(),
                why: String::new(),
                tone: if past {
                    VerdictTone::Past
                } else {
                    VerdictTone::Current
                },
            },
            // Запустились посреди свечи, а OI на её начале ещё нет.
            None => VerdictPlate::muted("загрузка…", String::new()),
        });

    let xau = Plate {
        caption: format!(
            "XAU · {} · {}",
            interval.label(),
            (inputs.clock)(shown.open_ms)
        ),
        number: format!("{} {}", format::price(shown.kline.close), trend.arrow()),
        waiting: false,
        note: match shown.oi {
            Some((change, _)) => format!("OI {}{}", format::thousands(change), oi_arrow(change)),
            None => format!("OI {WAIT}"),
        },
        marked: false,
    };
    let delta = shown.kline.delta();
    let delta_plate = Plate {
        caption: "дельта".to_owned(),
        number: format::thousands(delta),
        waiting: false,
        note: if delta < 0.0 {
            "бьют продавцы"
        } else {
            "бьют покупатели"
        }
        .to_owned(),
        marked: decision.is_some_and(Verdict::by_delta),
    };

    View {
        interval,
        verdict: verdict_plate,
        dim: inputs.feed.is_down(),
        xau,
        delta: delta_plate,
        premium: premium_plate(inputs, shown.open_ms, past, trend),
        comex: comex_plate(inputs, shown.open_ms, past),
        band: Band {
            slots,
            hovered: hovered.map(|(index, _)| index),
        },
        total: total(market, interval, first_open),
    }
}

/// Стрелка у строки OI: при «≈0» её нет.
fn oi_arrow(change: f64) -> &'static str {
    if change.abs() < format::ABOUT_ZERO {
        ""
    } else if change > 0.0 {
        " ↑"
    } else {
        " ↓"
    }
}

/// Высота бара: самый большой ΔOI ленты — 14, остальные пропорционально, не ниже 1.
fn bar_height(change: f64, peak: f64) -> u8 {
    if peak <= 0.0 {
        return 1;
    }
    let height = (change.abs() / peak * f64::from(BAR_MAX)).round();
    height.clamp(1.0, f64::from(BAR_MAX)) as u8
}

fn band(candles: &[Option<Candle>], flat_price: f64) -> Vec<Option<Bar>> {
    let peak = candles
        .iter()
        .flatten()
        .filter_map(|candle| candle.oi)
        .map(|(change, _)| change.abs())
        .fold(0.0, f64::max);
    candles
        .iter()
        .map(|candle| {
            let candle = candle.as_ref()?;
            let (change, _) = candle.oi?;
            let tone = match price_trend(price_change_pct(&candle.kline), flat_price) {
                Trend::Up => BarTone::Rise,
                Trend::Down => BarTone::Fall,
                Trend::Flat => BarTone::Flat,
            };
            Some(Bar {
                height: bar_height(change, peak),
                up: change >= 0.0,
                tone,
            })
        })
        .collect()
}

/// Премия и фандинг: у текущей свечи живые, у прошлой — какими были.
fn premium_plate(inputs: &Inputs, open_ms: i64, past: bool, trend: Trend) -> Plate {
    let market = inputs.market;
    let (premium, funding) = if past {
        (
            market.premium(inputs.interval, open_ms),
            market.funding_for(open_ms),
        )
    } else {
        (market.premium_now(), market.funding_now())
    };
    let caption = "премия · фандинг".to_owned();
    let Some(premium) = premium else {
        return Plate {
            caption,
            number: DASH.to_owned(),
            waiting: false,
            note: if past { "нет данных" } else { WAIT }.to_owned(),
            marked: false,
        };
    };
    let premium = premium * 100.0;
    let funding = funding.map(|rate| rate * 100.0);
    let chase = chase(premium, funding, inputs.thresholds);
    Plate {
        caption,
        number: format!(
            "{} · {}",
            format::premium(premium),
            funding.map_or_else(|| DASH.to_owned(), format::funding)
        ),
        waiting: false,
        note: chase.word().to_owned(),
        marked: premium_star(chase, trend),
    }
}

/// COMEX: у прошлой свечи — её окно, у текущей — последнее целое окно (Yahoo отстаёт).
fn comex_plate(inputs: &Inputs, open_ms: i64, past: bool) -> Plate {
    let interval = inputs.interval;
    let now = inputs.now_ms;
    let bare = |note: &str| Plate {
        caption: "COMEX".to_owned(),
        number: DASH.to_owned(),
        waiting: false,
        note: note.to_owned(),
        marked: false,
    };
    if nytime::is_weekend(if past { open_ms } else { now }) {
        return bare("рынок закрыт");
    }
    let missing = if inputs.yahoo_silent {
        "Yahoo молчит"
    } else {
        WAIT
    };
    let Some(comex) = inputs.comex else {
        return bare(missing);
    };
    let window = if past {
        comex.is_complete(open_ms, interval, now).then_some(open_ms)
    } else if inputs.yahoo_silent {
        // Последнее целое окно из старого ответа выдавало бы себя за свежее.
        None
    } else {
        comex.latest_complete(interval, now)
    };
    let Some(start) = window else {
        return bare(missing);
    };

    let caption = format!("COMEX · {}", (inputs.clock)(start));
    let volume = comex.volume(start, interval);
    if volume <= 0.0 {
        return Plate {
            caption,
            number: DASH.to_owned(),
            waiting: false,
            note: "COMEX стоял".to_owned(),
            marked: false,
        };
    }
    let ratio = comex
        .normal(interval)
        .filter(|normal| *normal > 0.0)
        .map(|normal| volume / normal);
    let big = ratio.is_some_and(|ratio| ratio >= inputs.thresholds.comex_big_ratio);
    Plate {
        caption,
        number: format::comex(volume, ratio),
        waiting: false,
        note: match ratio {
            None => WAIT,
            Some(_) if big => "крупные в деле",
            Some(_) => "только Binance",
        }
        .to_owned(),
        marked: big,
    }
}

/// Итог: текущий OI и его изменение за всю ленту — сумма ΔOI баров, то есть текущий OI
/// минус OI на начале первого слота.
fn total(market: &Market, interval: Interval, first_open: i64) -> [String; 2] {
    let span = interval.span();
    let Some((_, now)) = market.oi_now() else {
        return [format!("OI {DASH}"), format!("{WAIT} {span}")];
    };
    let change = match market.oi_at(first_open) {
        Some(start) => format::thousands(now - start),
        None => WAIT.to_owned(),
    };
    [format::open_interest(now), format!("{change} {span}")]
}

/// Вердикт при беде со связью — поверх любой свечи.
fn feed_verdict(feed: FeedState, now_ms: i64) -> Option<VerdictPlate> {
    match feed {
        FeedState::Blocked { code } => Some(VerdictPlate::muted(
            "Binance недоступен",
            format!("отсюда · {code}"),
        )),
        FeedState::Offline { retry_at_utc_ms } => Some(VerdictPlate::muted(
            "нет связи",
            format!("повтор через {} с", seconds_left(retry_at_utc_ms, now_ms)),
        )),
        FeedState::Connecting {
            after_failure: true,
        } => Some(VerdictPlate::muted("нет связи", "подключение…".to_owned())),
        FeedState::Connecting {
            after_failure: false,
        }
        | FeedState::Online => None,
    }
}

/// История ещё не пришла: цифры «—» серым, слова «…», пустая лента.
fn loading(inputs: &Inputs) -> View {
    let waiting = |caption: String, note: &str| Plate {
        caption,
        number: DASH.to_owned(),
        waiting: true,
        note: note.to_owned(),
        marked: false,
    };
    View {
        interval: inputs.interval,
        verdict: feed_verdict(inputs.feed, inputs.now_ms)
            .unwrap_or_else(|| VerdictPlate::muted("загрузка…", String::new())),
        dim: inputs.feed.is_down(),
        xau: waiting(
            format!("XAU · {}", inputs.interval.label()),
            &format!("OI {DASH}"),
        ),
        delta: waiting("дельта".to_owned(), WAIT),
        premium: waiting("премия · фандинг".to_owned(), WAIT),
        comex: waiting("COMEX".to_owned(), WAIT),
        band: Band::default(),
        total: [format!("OI {DASH}"), "история…".to_owned()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::interval::{DAY_MS, HOUR_MS, MINUTE_MS};
    use crate::core::market::History;
    use crate::core::settings::Settings;
    use crate::core::yahoo::Chart;

    /// 10.12.2026 00:00 UTC.
    const DAY: i64 = 1_796_860_800_000;
    const Q: i64 = 15 * MINUTE_MS;
    /// Объём свечи в снимке: дельта задаёт рыночные покупки.
    const VOLUME: f64 = 10_000.0;

    /// Бар макета: время (местное, UTC+2), закрытие, изменение цены %, ΔOI, дельта, премия %,
    /// фандинг %, объём COMEX, OI на конце.
    type MockBar = (&'static str, f64, f64, f64, f64, f64, f64, Option<f64>, f64);

    // `DATA` из design/strip.html: XAUUSDT 10.12.2026 из xau_snapshot.py.
    const MOCK_15M: [MockBar; 36] = [
        (
            "14:15",
            3790.5,
            0.291,
            166.0,
            1331.0,
            0.025,
            0.0,
            Some(1156.0),
            104851.0,
        ),
        (
            "14:30",
            3784.2,
            -0.167,
            85.0,
            -1085.0,
            0.041,
            0.0,
            Some(1160.0),
            104936.0,
        ),
        (
            "14:45",
            3780.6,
            -0.094,
            -194.0,
            143.0,
            0.055,
            0.0,
            Some(1094.0),
            104742.0,
        ),
        (
            "15:00",
            3790.2,
            0.255,
            -354.0,
            1251.0,
            0.041,
            0.0,
            Some(1932.0),
            104388.0,
        ),
        (
            "15:15",
            3805.4,
            0.401,
            -53.0,
            1980.0,
            0.057,
            0.0,
            Some(2967.0),
            104335.0,
        ),
        (
            "15:30",
            3788.1,
            -0.45,
            -608.0,
            -1857.0,
            0.044,
            0.0,
            Some(12733.0),
            103727.0,
        ),
        (
            "15:45",
            3787.4,
            -0.018,
            -462.0,
            1281.0,
            0.045,
            0.0,
            Some(4292.0),
            103265.0,
        ),
        (
            "16:00",
            3775.9,
            -0.305,
            -345.0,
            308.0,
            0.062,
            0.0,
            Some(4490.0),
            102919.0,
        ),
        (
            "16:15",
            3789.9,
            0.371,
            -458.0,
            -213.0,
            0.036,
            0.0,
            Some(3272.0),
            102461.0,
        ),
        (
            "16:30",
            3768.8,
            -0.554,
            -753.0,
            -62.0,
            0.064,
            0.0,
            Some(6770.0),
            101708.0,
        ),
        (
            "16:45",
            3770.4,
            0.042,
            -774.0,
            -303.0,
            0.025,
            0.0,
            Some(3690.0),
            100934.0,
        ),
        (
            "17:00",
            3760.2,
            -0.271,
            -1093.0,
            850.0,
            0.034,
            0.0,
            Some(6759.0),
            99841.0,
        ),
        (
            "17:15",
            3753.1,
            -0.187,
            -65.0,
            454.0,
            0.052,
            0.0,
            Some(3471.0),
            99775.0,
        ),
        (
            "17:30",
            3751.8,
            -0.035,
            581.0,
            -3497.0,
            0.033,
            0.0,
            Some(7501.0),
            100356.0,
        ),
        (
            "17:45",
            3739.7,
            -0.323,
            -366.0,
            -294.0,
            0.027,
            0.0,
            Some(3442.0),
            99990.0,
        ),
        (
            "18:00",
            3755.1,
            0.412,
            680.0,
            -752.0,
            0.027,
            0.0,
            Some(2926.0),
            100670.0,
        ),
        (
            "18:15",
            3742.3,
            -0.341,
            -118.0,
            1619.0,
            0.061,
            0.0,
            Some(2890.0),
            100552.0,
        ),
        (
            "18:30",
            3741.8,
            -0.012,
            331.0,
            500.0,
            0.052,
            0.0,
            Some(4831.0),
            100883.0,
        ),
        (
            "18:45",
            3740.2,
            -0.044,
            -64.0,
            -774.0,
            0.051,
            0.0,
            Some(2720.0),
            100819.0,
        ),
        (
            "19:00",
            3733.7,
            -0.173,
            -134.0,
            209.0,
            0.037,
            0.0,
            Some(2110.0),
            100685.0,
        ),
        (
            "19:15",
            3721.4,
            -0.329,
            -35.0,
            -1801.0,
            0.068,
            0.0,
            Some(4434.0),
            100651.0,
        ),
        (
            "19:30",
            3737.2,
            0.425,
            -413.0,
            55.0,
            0.053,
            0.0,
            Some(3421.0),
            100238.0,
        ),
        (
            "19:45",
            3727.0,
            -0.272,
            -70.0,
            -654.0,
            0.054,
            0.0,
            Some(1617.0),
            100168.0,
        ),
        (
            "20:00",
            3728.7,
            0.043,
            -320.0,
            82.0,
            0.055,
            0.0,
            Some(1953.0),
            99847.0,
        ),
        (
            "20:15",
            3728.1,
            -0.017,
            -133.0,
            116.0,
            0.057,
            0.0,
            Some(2019.0),
            99714.0,
        ),
        (
            "20:30",
            3726.6,
            -0.04,
            -355.0,
            -877.0,
            0.052,
            0.0,
            Some(1606.0),
            99359.0,
        ),
        (
            "20:45",
            3718.1,
            -0.228,
            133.0,
            -1078.0,
            0.045,
            0.0,
            Some(1316.0),
            99492.0,
        ),
        (
            "21:00",
            3713.9,
            -0.112,
            -439.0,
            -133.0,
            0.047,
            0.0,
            Some(2690.0),
            99053.0,
        ),
        (
            "21:15",
            3711.5,
            -0.064,
            117.0,
            -318.0,
            0.048,
            0.0,
            Some(881.0),
            99170.0,
        ),
        (
            "21:30",
            3703.9,
            -0.205,
            546.0,
            -1264.0,
            0.061,
            0.0,
            Some(2127.0),
            99716.0,
        ),
        (
            "21:45",
            3704.1,
            0.006,
            -382.0,
            -363.0,
            0.059,
            0.0,
            Some(1214.0),
            99335.0,
        ),
        (
            "22:00",
            3708.1,
            0.109,
            613.0,
            672.0,
            0.052,
            0.0013,
            Some(872.0),
            99948.0,
        ),
        (
            "22:15",
            3702.4,
            -0.154,
            269.0,
            -343.0,
            0.066,
            0.0013,
            Some(615.0),
            100216.0,
        ),
        (
            "22:30",
            3703.5,
            0.029,
            233.0,
            52.0,
            0.066,
            0.0013,
            Some(836.0),
            100449.0,
        ),
        (
            "22:45",
            3697.4,
            -0.163,
            -663.0,
            195.0,
            0.023,
            0.0013,
            Some(1981.0),
            99786.0,
        ),
        (
            "23:00", 3695.1, -0.063, -549.0, -673.0, 0.047, 0.0013, None, 99237.0,
        ),
    ];
    const MOCK_1H: [MockBar; 24] = [
        (
            "23:00",
            3835.5,
            -0.468,
            -480.0,
            -3402.0,
            0.031,
            0.0003,
            Some(10172.0),
            103267.0,
        ),
        (
            "00:00", 3832.7, -0.073, -248.0, -587.0, -0.056, 0.0003, None, 103019.0,
        ),
        (
            "01:00",
            3826.8,
            -0.154,
            2671.0,
            -661.0,
            0.055,
            0.0003,
            Some(4197.0),
            105689.0,
        ),
        (
            "02:00",
            3819.3,
            -0.198,
            1429.0,
            1725.0,
            0.057,
            0.0011,
            Some(3541.0),
            107118.0,
        ),
        (
            "03:00",
            3764.9,
            -1.425,
            -217.0,
            2567.0,
            0.077,
            0.0011,
            Some(11449.0),
            106901.0,
        ),
        (
            "04:00",
            3786.0,
            0.561,
            -1832.0,
            3121.0,
            0.032,
            0.0011,
            Some(5954.0),
            105069.0,
        ),
        (
            "05:00",
            3782.5,
            -0.094,
            799.0,
            -390.0,
            0.044,
            0.0011,
            Some(3141.0),
            105868.0,
        ),
        (
            "06:00",
            3799.9,
            0.458,
            -1053.0,
            990.0,
            0.026,
            0.0,
            Some(3188.0),
            104815.0,
        ),
        (
            "07:00",
            3784.5,
            -0.404,
            -1873.0,
            -3204.0,
            0.043,
            0.0,
            Some(2667.0),
            102942.0,
        ),
        (
            "08:00",
            3788.1,
            0.096,
            -158.0,
            1778.0,
            0.046,
            0.0,
            Some(3032.0),
            102784.0,
        ),
        (
            "09:00",
            3770.0,
            -0.479,
            576.0,
            -601.0,
            0.041,
            0.0,
            Some(3418.0),
            103360.0,
        ),
        (
            "10:00",
            3774.7,
            0.123,
            1462.0,
            33.0,
            0.043,
            0.0,
            Some(5815.0),
            104822.0,
        ),
        (
            "11:00",
            3765.1,
            -0.254,
            372.0,
            -837.0,
            0.032,
            0.0,
            Some(3685.0),
            105194.0,
        ),
        (
            "12:00",
            3782.6,
            0.465,
            -378.0,
            343.0,
            0.05,
            0.0,
            Some(3115.0),
            104816.0,
        ),
        (
            "13:00",
            3785.1,
            0.067,
            -141.0,
            -624.0,
            0.062,
            0.0,
            Some(3400.0),
            104675.0,
        ),
        (
            "14:00",
            3780.6,
            -0.12,
            67.0,
            344.0,
            0.055,
            0.0,
            Some(4058.0),
            104742.0,
        ),
        (
            "15:00",
            3787.4,
            0.179,
            -1477.0,
            2655.0,
            0.045,
            0.0,
            Some(21924.0),
            103265.0,
        ),
        (
            "16:00",
            3770.4,
            -0.45,
            -2331.0,
            -270.0,
            0.025,
            0.0,
            Some(18222.0),
            100934.0,
        ),
        (
            "17:00",
            3739.7,
            -0.813,
            -944.0,
            -2487.0,
            0.027,
            0.0,
            Some(21173.0),
            99990.0,
        ),
        (
            "18:00",
            3740.2,
            0.013,
            830.0,
            593.0,
            0.051,
            0.0,
            Some(13367.0),
            100819.0,
        ),
        (
            "19:00",
            3727.0,
            -0.351,
            -652.0,
            -2192.0,
            0.054,
            0.0,
            Some(11582.0),
            100168.0,
        ),
        (
            "20:00",
            3718.1,
            -0.241,
            -676.0,
            -1756.0,
            0.045,
            0.0,
            Some(6894.0),
            99492.0,
        ),
        (
            "21:00",
            3704.1,
            -0.375,
            -157.0,
            -2078.0,
            0.059,
            0.0,
            Some(6912.0),
            99335.0,
        ),
        (
            "22:00",
            3697.4,
            -0.18,
            451.0,
            575.0,
            0.023,
            0.0013,
            Some(4304.0),
            99786.0,
        ),
    ];
    /// `prem_now` и `fund_now` макета, %.
    const PREMIUM_NOW_PCT: f64 = 0.045;
    const FUNDING_NOW_PCT: f64 = 0.00129;
    /// «Обычный» объём COMEX 10.12.2026 (ТЗ, раздел 3); для 5m макет его не знает.
    const NORMALS: [Option<f64>; Interval::COUNT] = [None, Some(1102.0), Some(4564.0)];
    /// Момент снимка 15м — 23:07:30 местного, и 1ч — 22:50 местного (в макете 1ч кончается
    /// свечой 22:00).
    const NOW_15M: i64 = DAY + 21 * HOUR_MS + 7 * MINUTE_MS + 30_000;
    const NOW_1H: i64 = DAY + 20 * HOUR_MS + 50 * MINUTE_MS;
    /// Бары 15м макета на сетке 5 минут: момент 23:02:30 местного, текущая свеча — 23:00.
    const NOW_5M: i64 = DAY + 21 * HOUR_MS + 2 * MINUTE_MS + 30_000;

    /// Выплаты фандинга 10.12.2026 каждые 4 часа с 00:00 UTC, доли: по столбцу фандинга
    /// макета — ставка первой выплаты после начала свечи.
    fn funding() -> Vec<(i64, f64)> {
        let rates = [0.000_003, 0.000_011, 0.0, 0.0, 0.0, 0.0];
        rates
            .iter()
            .enumerate()
            .map(|(index, rate)| (DAY + index as i64 * 4 * HOUR_MS, *rate))
            .collect()
    }

    /// Время макета: местное UTC+2.
    fn local_clock(ms: i64) -> String {
        let minute = (ms + 2 * HOUR_MS).div_euclid(MINUTE_MS).rem_euclid(24 * 60);
        format::clock((minute / 60) as u32, (minute % 60) as u32)
    }

    /// История из баров макета: свечи с теми же закрытием, изменением цены и дельтой, OI на
    /// концах свечей, премии; текущая свеча — последняя.
    fn mock_history(interval: Interval, rows: &[MockBar], now: i64) -> History {
        let len = interval.ms();
        let first_open = interval.open_of(now) - (rows.len() as i64 - 1) * len;
        let mut history = History::default();
        let (_, _, _, first_change, _, _, _, _, first_end) = rows[0];
        history
            .oi_points
            .push((first_open, first_end - first_change));
        for (index, row) in rows.iter().enumerate() {
            let (_, close, change_pct, _, delta, premium_pct, _, _, oi_end) = *row;
            let open_ms = first_open + index as i64 * len;
            history.klines[interval.index()].push(Kline {
                open_ms,
                open: close / (1.0 + change_pct / 100.0),
                close,
                volume: VOLUME,
                taker_buy: (delta + VOLUME) / 2.0,
            });
            history.premiums[interval.index()].push((open_ms, premium_pct / 100.0));
            if index + 1 < rows.len() {
                history.oi_points.push((open_ms + len, oi_end));
            }
        }
        history.funding = funding();
        history.oi_sample = (now, rows[rows.len() - 1].8);
        history.premium_now = PREMIUM_NOW_PCT / 100.0;
        history
    }

    fn load(history: History) -> Market {
        let mut market = Market::default();
        market.load_history(history);
        market.apply_mark(FUNDING_NOW_PCT / 100.0, DAY + DAY_MS);
        market
    }

    fn mock_market(interval: Interval, rows: &[MockBar], now: i64) -> Market {
        load(mock_history(interval, rows, now))
    }

    /// Объёмы COMEX макета 5-минутками в начале своих окон.
    fn mock_comex(interval: Interval, rows: &[MockBar], now: i64, market_time_ms: i64) -> Comex {
        let first_open = interval.open_of(now) - (rows.len() as i64 - 1) * interval.ms();
        let bars = rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                row.7
                    .map(|volume| (first_open + index as i64 * interval.ms(), volume))
            })
            .collect();
        Comex::with_normals(
            Chart {
                bars,
                market_time_ms,
            },
            NORMALS,
        )
    }

    struct Case {
        market: Market,
        comex: Option<Comex>,
        yahoo_silent: bool,
        feed: FeedState,
        interval: Interval,
        now: i64,
    }

    impl Case {
        fn quarter() -> Self {
            Self {
                market: mock_market(Interval::M15, &MOCK_15M, NOW_15M),
                // Yahoo дошёл до 23:00 местного: окно 22:45 целое, 23:00 — нет.
                comex: Some(mock_comex(
                    Interval::M15,
                    &MOCK_15M,
                    NOW_15M,
                    DAY + 21 * HOUR_MS,
                )),
                yahoo_silent: false,
                feed: FeedState::Online,
                interval: Interval::M15,
                now: NOW_15M,
            }
        }

        fn hour() -> Self {
            Self {
                market: mock_market(Interval::H1, &MOCK_1H, NOW_1H),
                comex: Some(mock_comex(
                    Interval::H1,
                    &MOCK_1H,
                    NOW_1H,
                    DAY + 20 * HOUR_MS + 45 * MINUTE_MS,
                )),
                yahoo_silent: false,
                feed: FeedState::Online,
                interval: Interval::H1,
                now: NOW_1H,
            }
        }

        fn view(&self, hover: Option<usize>) -> View {
            let thresholds = Settings::default().thresholds();
            build(&Inputs {
                market: &self.market,
                comex: self.comex.as_ref(),
                yahoo_silent: self.yahoo_silent,
                feed: self.feed,
                thresholds: &thresholds,
                interval: self.interval,
                hover,
                now_ms: self.now,
                clock: &local_clock,
            })
        }
    }

    fn plate(caption: &str, number: &str, note: &str, marked: bool) -> Plate {
        Plate {
            caption: caption.to_owned(),
            number: number.to_owned(),
            waiting: false,
            note: note.to_owned(),
            marked,
        }
    }

    fn verdict_plate(text: &str, why: &str, tone: VerdictTone) -> VerdictPlate {
        VerdictPlate {
            text: text.to_owned(),
            why: why.to_owned(),
            tone,
        }
    }

    /// Индекс бара макета по его времени.
    fn slot_of(rows: &[MockBar], time: &str) -> usize {
        rows.iter()
            .position(|row| row.0 == time)
            .unwrap_or_else(|| panic!("в макете нет бара {time}"))
    }

    #[test]
    fn snapshot_live_15m() {
        let view = Case::quarter().view(None);
        assert_eq!(
            view.verdict,
            verdict_plate("выходят лонги", "", VerdictTone::Current)
        );
        assert!(!view.dim);
        assert_eq!(
            view.xau,
            plate("XAU · 15м · 23:00", "3 695.1 ↓", "OI −0.5k ↓", false)
        );
        assert_eq!(view.delta, plate("дельта", "−0.7k", "бьют продавцы", false));
        assert_eq!(
            view.premium,
            plate(
                "премия · фандинг",
                "+0.04% · 0.001%",
                "никто не гонится",
                false
            )
        );
        assert_eq!(
            view.comex,
            plate("COMEX · 22:45", "2.0k ×1.8", "только Binance", false)
        );
        assert_eq!(view.total, ["OI 99.2k", "−5.4k за 9 ч"]);
        assert_eq!(view.band.slots.len(), 36);
        assert!(view.band.slots.iter().all(Option::is_some));
        assert_eq!(view.band.hovered, None);
        // 17:00 — самый большой ΔOI (−1093): 14 вниз, цена упала.
        let peak = slot_of(&MOCK_15M, "17:00");
        assert_eq!(
            view.band.slots[peak],
            Some(Bar {
                height: 14,
                up: false,
                tone: BarTone::Fall
            })
        );
        assert_eq!(
            view.band.slots[slot_of(&MOCK_15M, "17:30")],
            Some(Bar {
                height: 7,
                up: true,
                tone: BarTone::Flat
            })
        );
        assert_eq!(
            view.band.slots[35],
            Some(Bar {
                height: 7,
                up: false,
                tone: BarTone::Fall
            })
        );
    }

    #[test]
    fn snapshot_15m_17_30_shorts_into_bids_with_a_star_at_delta() {
        let at = slot_of(&MOCK_15M, "17:30");
        let view = Case::quarter().view(Some(at));
        assert_eq!(
            view.verdict,
            verdict_plate("шорты в лимитки", "", VerdictTone::Past)
        );
        assert_eq!(
            view.xau,
            plate("XAU · 15м · 17:30", "3 751.8 →", "OI +0.6k ↑", false)
        );
        assert_eq!(view.delta, plate("дельта", "−3.5k", "бьют продавцы", true));
        assert_eq!(
            view.premium,
            plate(
                "премия · фандинг",
                "+0.03% · 0.000%",
                "никто не гонится",
                false
            )
        );
        assert_eq!(
            view.comex,
            plate("COMEX · 17:30", "7.5k ×6.8", "крупные в деле", true)
        );
        assert_eq!(view.band.hovered, Some(at));
        // Итог — за всю ленту, от наведения не зависит.
        assert_eq!(view.total, ["OI 99.2k", "−5.4k за 9 ч"]);
    }

    #[test]
    fn snapshot_15m_15_30_big_money_on_comex() {
        let view = Case::quarter().view(Some(slot_of(&MOCK_15M, "15:30")));
        assert_eq!(
            view.comex,
            plate("COMEX · 15:30", "12.7k ×11.6", "крупные в деле", true)
        );
        assert_eq!(view.verdict.tone, VerdictTone::Past);
    }

    #[test]
    fn snapshot_1h() {
        let case = Case::hour();
        let live = case.view(None);
        assert_eq!(
            live.verdict,
            verdict_plate("новые шорты", "", VerdictTone::Current)
        );
        assert_eq!(
            live.xau,
            plate("XAU · 1ч · 22:00", "3 697.4 ↓", "OI +0.5k ↑", false)
        );
        assert_eq!(
            live.delta,
            plate("дельта", "+0.6k", "бьют покупатели", false)
        );
        assert_eq!(live.total, ["OI 99.8k", "−4.0k за сутки"]);
        assert_eq!(live.band.slots.len(), 24);

        let view = case.view(Some(slot_of(&MOCK_1H, "15:00")));
        assert_eq!(
            view.verdict,
            verdict_plate("закрываются шорты", "", VerdictTone::Past)
        );
        assert_eq!(
            view.comex,
            plate("COMEX · 15:00", "21.9k ×4.8", "крупные в деле", true)
        );
        // Цена выросла, а за лонгом никто не гонится — звезда у премии.
        assert_eq!(
            view.premium,
            plate(
                "премия · фандинг",
                "+0.04% · 0.000%",
                "никто не гонится",
                true
            )
        );
        // 02:00 местного — выплата ровно в начале свечи: ставка следующей.
        let view = case.view(Some(slot_of(&MOCK_1H, "02:00")));
        assert_eq!(view.premium.number, "+0.06% · 0.001%");
        // Час перерыва COMEX.
        let view = case.view(Some(slot_of(&MOCK_1H, "00:00")));
        assert_eq!(
            view.comex,
            plate("COMEX · 00:00", "—", "COMEX стоял", false)
        );
    }

    #[test]
    fn five_minute_window() {
        let case = Case {
            market: mock_market(Interval::M5, &MOCK_15M, NOW_5M),
            // Yahoo дошёл до 22:55 местного: окно 22:50 целое, 22:55 — нет.
            comex: Some(mock_comex(
                Interval::M5,
                &MOCK_15M,
                NOW_5M,
                DAY + 20 * HOUR_MS + 55 * MINUTE_MS,
            )),
            yahoo_silent: false,
            feed: FeedState::Online,
            interval: Interval::M5,
            now: NOW_5M,
        };
        let view = case.view(None);
        assert_eq!(view.xau.caption, "XAU · 5м · 23:00");
        // У каждой свечи ленты есть ΔOI: точки 5m легли на свои границы.
        assert_eq!(view.band.slots.len(), 36);
        assert!(view.band.slots.iter().all(Option::is_some));
        assert_eq!(view.total, ["OI 99.2k", "−5.4k за 3 ч"]);
        // Окно COMEX — одна 5-минутка Yahoo; нормы 5m в макете нет.
        assert_eq!(view.comex, plate("COMEX · 22:50", "0.8k ×—", "…", false));

        // +0.042 %: на 5м цена уже растёт (порог 0.04), на 15м ещё стоит (порог 0.05).
        let at = slot_of(&MOCK_15M, "16:45");
        let past = case.view(Some(at));
        assert_eq!(past.xau.caption, "XAU · 5м · 20:55");
        assert_eq!(
            past.verdict,
            verdict_plate("закрываются шорты", "", VerdictTone::Past)
        );
        assert_eq!(
            Case::quarter().view(Some(at)).verdict,
            verdict_plate("закрывают позиции", "", VerdictTone::Past)
        );
    }

    #[test]
    fn hovering_the_current_or_an_empty_slot_shows_the_current_candle() {
        let case = Case::quarter();
        let live = case.view(None);
        assert_eq!(case.view(Some(35)), live);
        assert_eq!(case.view(Some(36)), live);
        assert_eq!(case.view(Some(500)), live);

        // Слот без OI на границе — пустой, наводить не на что.
        let mut history = mock_history(Interval::M15, &MOCK_15M, NOW_15M);
        let gap = NOW_15M - 6 * Q;
        let gap = Interval::M15.open_of(gap);
        history.oi_points.retain(|(time, _)| *time != gap);
        let case = Case {
            market: load(history),
            ..Case::quarter()
        };
        let view = case.view(None);
        // Свеча, начавшаяся на этой границе, и та, что на ней кончилась.
        let slot = 35 - 6;
        assert_eq!(view.band.slots[slot], None, "начало свечи неизвестно");
        assert_eq!(view.band.slots[slot - 1], None, "конец свечи неизвестен");
        assert!(view.band.slots[slot - 2].is_some() && view.band.slots[slot + 1].is_some());
        assert_eq!(case.view(Some(slot)).band.hovered, None);
        // Итог считается от начала ленты до текущего OI — пропуск внутри ему не мешает.
        assert_eq!(view.total, ["OI 99.2k", "−5.4k за 9 ч"]);
    }

    #[test]
    fn a_past_candle_without_premium_says_no_data() {
        let mut history = mock_history(Interval::M15, &MOCK_15M, NOW_15M);
        let at = slot_of(&MOCK_15M, "17:30");
        history.premiums[Interval::M15.index()].remove(at);
        let case = Case {
            market: load(history),
            ..Case::quarter()
        };
        assert_eq!(
            case.view(Some(at)).premium,
            plate("премия · фандинг", "—", "нет данных", false)
        );
    }

    #[test]
    fn loading_before_the_history_arrives() {
        let case = Case {
            market: Market::default(),
            comex: None,
            feed: FeedState::Connecting {
                after_failure: false,
            },
            ..Case::quarter()
        };
        let view = case.view(Some(3));
        let waiting = |caption: &str, note: &str| Plate {
            caption: caption.to_owned(),
            number: "—".to_owned(),
            waiting: true,
            note: note.to_owned(),
            marked: false,
        };
        assert_eq!(
            view.verdict,
            verdict_plate("загрузка…", "", VerdictTone::Muted)
        );
        assert!(!view.dim);
        assert_eq!(view.xau, waiting("XAU · 15м", "OI —"));
        assert_eq!(view.delta, waiting("дельта", "…"));
        assert_eq!(view.premium, waiting("премия · фандинг", "…"));
        assert_eq!(view.comex, waiting("COMEX", "…"));
        assert_eq!(view.band, Band::default());
        assert_eq!(view.total, ["OI —", "история…"]);
    }

    #[test]
    fn started_mid_candle_without_its_start_point() {
        let mut history = mock_history(Interval::M15, &MOCK_15M, NOW_15M);
        let current_open = Interval::M15.open_of(NOW_15M);
        history.oi_points.retain(|(time, _)| *time != current_open);
        let case = Case {
            market: load(history),
            ..Case::quarter()
        };
        let view = case.view(None);
        assert_eq!(
            view.verdict,
            verdict_plate("загрузка…", "", VerdictTone::Muted)
        );
        assert_eq!(view.xau.note, "OI …");
        assert!(!view.delta.marked);
        assert_eq!(view.band.slots[35], None);
        assert_eq!(view.band.slots[34], None);
    }

    #[test]
    fn connection_trouble_keeps_the_data_dimmed() {
        let mut case = Case::quarter();
        case.feed = FeedState::Offline {
            retry_at_utc_ms: NOW_15M + 9_200,
        };
        let live = Case::quarter().view(None);
        let view = case.view(None);
        assert_eq!(
            view.verdict,
            verdict_plate("нет связи", "повтор через 10 с", VerdictTone::Muted)
        );
        assert!(view.dim);
        assert_eq!(
            (&view.xau, &view.band, &view.total),
            (&live.xau, &live.band, &live.total)
        );
        // Наведение работает и без связи, но вердикт говорит о связи.
        let at = slot_of(&MOCK_15M, "17:30");
        let hovered = case.view(Some(at));
        assert_eq!(hovered.verdict.text, "нет связи");
        assert_eq!(hovered.xau.caption, "XAU · 15м · 17:30");

        case.feed = FeedState::Connecting {
            after_failure: true,
        };
        assert_eq!(
            case.view(None).verdict,
            verdict_plate("нет связи", "подключение…", VerdictTone::Muted)
        );
        case.feed = FeedState::Blocked { code: 451 };
        let view = case.view(None);
        assert_eq!(
            view.verdict,
            verdict_plate("Binance недоступен", "отсюда · 451", VerdictTone::Muted)
        );
        assert!(view.dim);

        // Нет связи с самого запуска — плашки загрузки, тоже приглушённые.
        case.market = Market::default();
        case.feed = FeedState::Offline {
            retry_at_utc_ms: NOW_15M + 1_000,
        };
        let view = case.view(None);
        assert_eq!(view.verdict.why, "повтор через 1 с");
        assert!(view.dim);
        assert_eq!(view.total, ["OI —", "история…"]);
    }

    #[test]
    fn comex_states() {
        let bare = |note: &str| plate("COMEX", "—", note, false);
        // Yahoo ещё не ответил и Yahoo молчит.
        let mut case = Case {
            comex: None,
            ..Case::quarter()
        };
        assert_eq!(case.view(None).comex, bare("…"));
        case.yahoo_silent = true;
        assert_eq!(case.view(None).comex, bare("Yahoo молчит"));
        // Молчит, но старые целые окна прошлых свечей остаются.
        let mut case = Case {
            yahoo_silent: true,
            ..Case::quarter()
        };
        assert_eq!(case.view(None).comex, bare("Yahoo молчит"));
        assert_eq!(
            case.view(Some(slot_of(&MOCK_15M, "15:30"))).comex.number,
            "12.7k ×11.6"
        );
        // Окно прошлой свечи, до которого Yahoo ещё не дошёл.
        case.yahoo_silent = false;
        case.comex = Some(mock_comex(
            Interval::M15,
            &MOCK_15M,
            NOW_15M,
            DAY + 20 * HOUR_MS + 50 * MINUTE_MS,
        ));
        assert_eq!(case.view(Some(34)).comex, bare("…"));
        assert_eq!(case.view(None).comex.caption, "COMEX · 22:30");

        // Суббота: рынок закрыт, перп торгуется.
        let mut weekend = Case::quarter();
        weekend.now = DAY + 2 * DAY_MS + 12 * HOUR_MS;
        assert_eq!(weekend.view(None).comex, bare("рынок закрыт"));
        assert_eq!(weekend.view(None).verdict.tone, VerdictTone::Current);

        // Перерыв 17:00–18:00 по Нью-Йорку: окно целое и пустое.
        let mut pause = Case::quarter();
        pause.now = DAY + 22 * HOUR_MS + 20 * MINUTE_MS;
        pause.comex = Some(mock_comex(
            Interval::M15,
            &MOCK_15M,
            NOW_15M,
            DAY + 22 * HOUR_MS - 2_000,
        ));
        assert_eq!(
            pause.view(None).comex,
            plate("COMEX · 00:00", "—", "COMEX стоял", false)
        );

        // Нормы нет — кратность неизвестна.
        let mut unknown = Case::quarter();
        unknown.comex = Some(Comex::with_normals(
            Chart {
                bars: vec![(DAY + 20 * HOUR_MS + 45 * MINUTE_MS, 1981.0)],
                market_time_ms: DAY + 21 * HOUR_MS,
            },
            [None; Interval::COUNT],
        ));
        assert_eq!(
            unknown.view(None).comex,
            plate("COMEX · 22:45", "2.0k ×—", "…", false)
        );
    }

    #[test]
    fn the_band_shifts_left_on_a_new_candle() {
        // 37 свечей; ΔOI: самый большой (+1000) — у 11-й, у остальных ±100 и ±50.
        let start = DAY + 12 * HOUR_MS;
        let change = |index: i64| match index {
            11 => 1000.0,
            _ if index % 2 == 0 => 100.0,
            _ => -50.0,
        };
        let mut history = History::default();
        let mut oi = 100_000.0;
        for index in 0..37 {
            let open_ms = start + index * Q;
            let close = 3700.0 + index as f64;
            history.klines[Interval::M15.index()].push(Kline {
                open_ms,
                open: if index % 3 == 0 {
                    close - 5.0
                } else {
                    close + 5.0
                },
                close,
                volume: VOLUME,
                taker_buy: VOLUME / 2.0,
            });
            history.oi_points.push((open_ms, oi));
            oi += change(index);
        }
        let last_open = start + 36 * Q;
        let before_now = last_open + 5 * MINUTE_MS;
        // Текущий OI — то, чем кончится 36-я свеча.
        history.oi_sample = (before_now, oi - change(36) + 50.0);
        let mut case = Case {
            market: load(history),
            comex: None,
            interval: Interval::M15,
            now: before_now,
            ..Case::quarter()
        };
        let before = case.view(None);

        // Началась 37-я: на её начале OI тот же, что был текущим.
        let next_open = last_open + Q;
        let oi_now = oi - change(36) + 50.0;
        case.market.apply_oi_points(&[(next_open, oi_now)]);
        case.market.apply_kline(
            Interval::M15,
            Kline {
                open_ms: next_open,
                open: 3800.0,
                close: 3800.0,
                volume: 0.0,
                taker_buy: 0.0,
            },
        );
        case.now = next_open + MINUTE_MS;
        case.market.apply_oi_sample(case.now, oi_now);
        let after = case.view(None);

        assert_eq!(after.band.slots.len(), 36);
        assert_eq!(after.band.slots[..35], before.band.slots[1..]);
        assert_eq!(
            after.band.slots[35],
            Some(Bar {
                height: 1,
                up: true,
                tone: BarTone::Flat
            })
        );
        assert_eq!(after.xau.caption, "XAU · 15м · 23:15");
        assert_eq!(after.xau.note, "OI ≈0");
    }

    fn reading(price_change_pct: f64, oi_change: f64, delta: f64) -> Reading {
        // При OI 100 000 порог «OI стоит» 0.05 % — ровно 50.
        Reading {
            price_change_pct,
            oi_change,
            oi_end: 100_000.0,
            delta,
        }
    }

    #[test]
    fn verdict_rules_at_threshold_edges() {
        let quarter = |price, oi, delta| verdict(&reading(price, oi, delta), 0.05, 0.05);
        // 1. OI стоит: |ΔOI| < 50; ровно 50 — уже движение.
        assert_eq!(quarter(0.3, 49.99, 1.0), Verdict::OiFlat);
        assert_eq!(quarter(0.0, -49.99, 1.0), Verdict::OiFlat);
        assert_eq!(quarter(0.3, 50.0, 1.0), Verdict::NewLongs);
        assert_eq!(quarter(0.3, -50.0, 1.0), Verdict::ShortsCovering);
        // 2 и 3. Цена стоит (|Δ| < 0.05), OI растёт — решает дельта, ноль — покупатели.
        assert_eq!(quarter(0.0499, 50.0, -0.01), Verdict::ShortsIntoBids);
        assert_eq!(quarter(-0.0499, 50.0, 0.0), Verdict::LongsIntoOffers);
        // 4. Цена стоит, OI падает.
        assert_eq!(quarter(0.0, -50.0, -100.0), Verdict::Closing);
        // 5–8. Ровно порог цены — уже движение.
        assert_eq!(quarter(0.05, 50.0, 0.0), Verdict::NewLongs);
        assert_eq!(quarter(-0.05, 50.0, 0.0), Verdict::NewShorts);
        assert_eq!(quarter(0.05, -50.0, 0.0), Verdict::ShortsCovering);
        assert_eq!(quarter(-0.05, -50.0, 0.0), Verdict::LongsExiting);
        // На 1ч порог цены 0.08: изменение 0.07 там «стоит», а на 15м — рост.
        assert_eq!(
            verdict(&reading(0.07, 60.0, -1.0), 0.08, 0.05),
            Verdict::ShortsIntoBids
        );
        assert_eq!(quarter(0.07, 60.0, -1.0), Verdict::NewLongs);
        // Звезда у дельты — только когда решила она.
        assert!(Verdict::ShortsIntoBids.by_delta() && Verdict::LongsIntoOffers.by_delta());
        assert!(!Verdict::Closing.by_delta() && !Verdict::OiFlat.by_delta());
    }

    #[test]
    fn chasing_at_threshold_edges() {
        let thresholds = Settings::default().thresholds();
        let at = |premium, funding| chase(premium, funding, &thresholds);
        assert_eq!(at(0.10, Some(0.0)), Chase::Long);
        assert_eq!(at(0.0999, Some(0.0)), Chase::Nobody);
        assert_eq!(at(-0.05, Some(0.0)), Chase::Short);
        assert_eq!(at(-0.0499, Some(0.0)), Chase::Nobody);
        assert_eq!(at(0.0, Some(0.010)), Chase::Long);
        assert_eq!(at(0.0, Some(0.0099)), Chase::Nobody);
        assert_eq!(at(0.0, Some(-0.010)), Chase::Short);
        assert_eq!(at(0.0, Some(-0.0099)), Chase::Nobody);
        assert_eq!(at(0.0, None), Chase::Nobody);
        // Лонг проверяется первым.
        assert_eq!(at(0.2, Some(-0.02)), Chase::Long);
        // Звезда у премии: гонятся в любую сторону или рост без погони.
        assert!(premium_star(Chase::Long, Trend::Down));
        assert!(premium_star(Chase::Short, Trend::Flat));
        assert!(premium_star(Chase::Nobody, Trend::Up));
        assert!(!premium_star(Chase::Nobody, Trend::Down));
        assert!(!premium_star(Chase::Nobody, Trend::Flat));
    }

    #[test]
    fn price_arrow_and_bar_heights() {
        let kline = |open, close| Kline {
            open_ms: 0,
            open,
            close,
            volume: 0.0,
            taker_buy: 0.0,
        };
        assert!((price_change_pct(&kline(3700.0, 3703.7)) - 0.1).abs() < 1e-9);
        assert_eq!(price_change_pct(&kline(0.0, 1.0)), 0.0);
        assert_eq!(price_trend(0.049, 0.05), Trend::Flat);
        assert_eq!(price_trend(-0.05, 0.05), Trend::Down);
        assert_eq!(price_trend(0.05, 0.05).arrow(), '↑');
        assert_eq!(bar_height(-1093.0, 1093.0), 14);
        assert_eq!(bar_height(581.0, 1093.0), 7);
        assert_eq!(bar_height(1.0, 1093.0), 1);
        assert_eq!(bar_height(0.0, 0.0), 1);
        assert_eq!(oi_arrow(49.0), "");
        assert_eq!(oi_arrow(-50.0), " ↓");
    }
}
