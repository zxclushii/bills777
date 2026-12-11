//! Настройки `%AppData%\bills777\settings.json` (ТЗ, раздел 9): положение, окно и «поверх всех»
//! пишет сама программа, пороги и сочетание клавиш правятся руками. Здесь — разбор, проверка
//! и текст файла; чтение и запись — в `win/`.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::interval::Interval;
use super::view::Thresholds;

/// Неизвестное поле — ошибка: опечатка в имени порога иначе молча ничего бы не меняла.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub window: Interval,
    /// Левый верхний угол в пикселях виртуального экрана.
    pub x: i32,
    pub y: i32,
    pub always_on_top: bool,
    pub hotkey: String,
    pub flat_price_pct_5m: f64,
    pub flat_price_pct_15m: f64,
    pub flat_price_pct_1h: f64,
    pub flat_oi_pct: f64,
    pub chase_premium_long_pct: f64,
    pub chase_premium_short_pct: f64,
    pub chase_funding_pct: f64,
    pub comex_big_ratio: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            window: Interval::M15,
            x: 625,
            y: 8,
            always_on_top: true,
            hotkey: "Ctrl+Alt+X".to_owned(),
            // При 0.04 на 5m «стоят» те же 4 свечи из 10, что при 0.05 на 15m и 0.08 на 1h
            // (XAUUSDT, последние 1000 свечей каждого окна на 11.12.2026).
            flat_price_pct_5m: 0.04,
            flat_price_pct_15m: 0.05,
            flat_price_pct_1h: 0.08,
            flat_oi_pct: 0.05,
            chase_premium_long_pct: 0.10,
            chase_premium_short_pct: -0.05,
            chase_funding_pct: 0.010,
            comex_big_ratio: 3.0,
        }
    }
}

impl Settings {
    /// Разбор и проверка текста файла. Ошибка говорит, что не так, — для журнала.
    pub fn parse(text: &str) -> Result<Self> {
        let settings: Self =
            serde_json::from_str(text).context("settings.json does not parse as settings")?;
        settings.validate()?;
        Ok(settings)
    }

    fn validate(&self) -> Result<()> {
        let non_negative = [
            ("flat_price_pct_5m", self.flat_price_pct_5m),
            ("flat_price_pct_15m", self.flat_price_pct_15m),
            ("flat_price_pct_1h", self.flat_price_pct_1h),
            ("flat_oi_pct", self.flat_oi_pct),
            ("chase_funding_pct", self.chase_funding_pct),
        ];
        for (name, value) in non_negative {
            ensure!(
                value.is_finite() && value >= 0.0,
                "{name} must be a number not below 0, got {value}"
            );
        }
        ensure!(
            self.chase_premium_long_pct.is_finite() && self.chase_premium_short_pct.is_finite(),
            "chase_premium_long_pct and chase_premium_short_pct must be numbers, got {} and {}",
            self.chase_premium_long_pct,
            self.chase_premium_short_pct
        );
        ensure!(
            self.chase_premium_short_pct < self.chase_premium_long_pct,
            "chase_premium_short_pct ({}) must be below chase_premium_long_pct ({})",
            self.chase_premium_short_pct,
            self.chase_premium_long_pct
        );
        ensure!(
            self.comex_big_ratio.is_finite() && self.comex_big_ratio > 0.0,
            "comex_big_ratio must be a number above 0, got {}",
            self.comex_big_ratio
        );
        Hotkey::parse(&self.hotkey)?;
        Ok(())
    }

    /// Сочетание клавиш; настройки уже проверены, так что ошибка здесь — только у настроек,
    /// собранных в обход `parse`.
    pub fn hotkey(&self) -> Result<Hotkey> {
        Hotkey::parse(&self.hotkey)
    }

    pub fn thresholds(&self) -> Thresholds {
        Thresholds {
            flat_price_pct: [
                self.flat_price_pct_5m,
                self.flat_price_pct_15m,
                self.flat_price_pct_1h,
            ],
            flat_oi_pct: self.flat_oi_pct,
            chase_premium_long_pct: self.chase_premium_long_pct,
            chase_premium_short_pct: self.chase_premium_short_pct,
            chase_funding_pct: self.chase_funding_pct,
            comex_big_ratio: self.comex_big_ratio,
        }
    }

    /// Текст файла после того, как программа сменила окно, положение или «поверх всех»:
    /// то, что сейчас в файле, с её значениями этих четырёх полей — пороги, исправленные
    /// руками на ходу, не затираются. Файла нет — все настройки программы. Файл с ошибкой —
    /// ошибка: его не перезаписываем, пока пользователь не исправит.
    pub fn file_after_change(current_file: Option<&str>, app: &Self) -> Result<String> {
        let mut settings = match current_file {
            Some(text) => Self::parse(text)?,
            None => app.clone(),
        };
        settings.window = app.window;
        settings.x = app.x;
        settings.y = app.y;
        settings.always_on_top = app.always_on_top;
        settings.to_json()
    }

    pub fn to_json(&self) -> Result<String> {
        let mut text =
            serde_json::to_string_pretty(self).context("could not serialize settings")?;
        text.push('\n');
        Ok(text)
    }
}

/// Сочетание клавиш «спрятать / показать».
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Код клавиши Windows (virtual-key): у букв и цифр — их ASCII-код, F1–F24 — 0x70–0x87.
    pub key: u32,
}

/// Код F1; F24 — на 23 больше.
pub const VK_F1: u32 = 0x70;

impl Hotkey {
    /// «Ctrl+Alt+X»: модификаторы Ctrl (Control), Alt, Shift, Win в любом порядке и регистре
    /// и одна клавиша — буква, цифра или F1–F24.
    pub fn parse(text: &str) -> Result<Self> {
        let mut hotkey = Self {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            key: 0,
        };
        for part in text.split('+').map(str::trim) {
            let upper = part.to_ascii_uppercase();
            let flag = match upper.as_str() {
                "CTRL" | "CONTROL" => Some(&mut hotkey.ctrl),
                "ALT" => Some(&mut hotkey.alt),
                "SHIFT" => Some(&mut hotkey.shift),
                "WIN" => Some(&mut hotkey.win),
                _ => None,
            };
            if let Some(flag) = flag {
                ensure!(!*flag, "hotkey \"{text}\": {part} is given twice");
                *flag = true;
                continue;
            }
            ensure!(
                hotkey.key == 0,
                "hotkey \"{text}\": more than one key besides Ctrl, Alt, Shift and Win"
            );
            hotkey.key = key_code(&upper)
                .with_context(|| format!("hotkey \"{text}\": unknown key \"{part}\""))?;
        }
        ensure!(
            hotkey.key != 0,
            "hotkey \"{text}\": no key besides Ctrl, Alt, Shift and Win"
        );
        if !(hotkey.ctrl || hotkey.alt || hotkey.shift || hotkey.win) {
            bail!("hotkey \"{text}\": needs at least one of Ctrl, Alt, Shift or Win");
        }
        Ok(hotkey)
    }
}

/// Код клавиши по имени в верхнем регистре.
fn key_code(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(single), None) if single.is_ascii_uppercase() || single.is_ascii_digit() => {
            Some(u32::from(single))
        }
        (Some('F'), Some(_)) => {
            let number: u32 = name[1..].parse().ok()?;
            (1..=24).contains(&number).then(|| VK_F1 + number - 1)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пример из ТЗ, раздел 9.
    const EXAMPLE: &str = r#"{
  "window": "15m",
  "x": 625,
  "y": 8,
  "always_on_top": true,
  "hotkey": "Ctrl+Alt+X",
  "flat_price_pct_5m": 0.04,
  "flat_price_pct_15m": 0.05,
  "flat_price_pct_1h": 0.08,
  "flat_oi_pct": 0.05,
  "chase_premium_long_pct": 0.10,
  "chase_premium_short_pct": -0.05,
  "chase_funding_pct": 0.010,
  "comex_big_ratio": 3.0
}"#;

    #[test]
    fn the_example_from_the_spec_is_the_default() {
        assert_eq!(
            Settings::parse(EXAMPLE).expect("пример"),
            Settings::default()
        );
    }

    #[test]
    fn missing_fields_take_defaults() {
        let settings = Settings::parse(r#"{"window": "1h", "x": -1200}"#).expect("частичный");
        assert_eq!(settings.window, Interval::H1);
        assert_eq!(settings.x, -1200);
        assert_eq!(settings.y, 8);
        assert_eq!(settings.comex_big_ratio, 3.0);
        // Файл, записанный до окна 5m: без его порога и с окном 15m.
        let older = Settings::parse(
            r#"{"window": "15m", "flat_price_pct_15m": 0.06, "flat_price_pct_1h": 0.08}"#,
        )
        .expect("файл до окна 5m");
        assert_eq!(older.flat_price_pct_5m, 0.04);
        assert_eq!(older.thresholds().flat_price_pct, [0.04, 0.06, 0.08]);
        let five = Settings::parse(r#"{"window": "5m"}"#).expect("окно 5m");
        assert_eq!(five.window, Interval::M5);
        assert_eq!(Settings::parse("{}").expect("пустой"), Settings::default());
    }

    #[test]
    fn broken_files_say_why() {
        let error = |text: &str| format!("{:#}", Settings::parse(text).expect_err(text));
        assert!(error("").contains("does not parse"));
        assert!(error("{\"window\": \"30m\"}").contains("does not parse"));
        assert!(error("{\"flat_price_pct_5m\": -0.01}").contains("flat_price_pct_5m"));
        assert!(error("{\"flat_oi_pct\": \"0.05\"}").contains("does not parse"));
        assert!(error("{\"x\": 1.5}").contains("does not parse"));
        assert!(error("{\"flat_oi_pcnt\": 0.05}").contains("flat_oi_pcnt"));
        assert!(error("{\"flat_oi_pct\": -0.05}").contains("flat_oi_pct"));
        assert!(error("{\"comex_big_ratio\": 0}").contains("comex_big_ratio"));
        assert!(error("{\"chase_premium_long_pct\": -0.1}").contains("chase_premium_short_pct"));
        assert!(error("{\"hotkey\": \"Ctrl+Alt\"}").contains("no key"));
    }

    #[test]
    fn hotkeys() {
        let hotkey = Hotkey::parse("Ctrl+Alt+X").expect("по умолчанию");
        assert_eq!(
            hotkey,
            Hotkey {
                ctrl: true,
                alt: true,
                shift: false,
                win: false,
                key: u32::from(b'X'),
            }
        );
        let hotkey = Hotkey::parse(" control + shift + f12 ").expect("F12");
        assert!(hotkey.ctrl && hotkey.shift && !hotkey.alt);
        assert_eq!(hotkey.key, VK_F1 + 11);
        assert_eq!(Hotkey::parse("Win+7").expect("цифра").key, u32::from(b'7'));
        assert_eq!(Hotkey::parse("Alt+F24").expect("F24").key, 0x87);
        for wrong in [
            "X",
            "Ctrl+Ctrl+X",
            "Ctrl+X+Y",
            "Ctrl+F25",
            "Ctrl+F0",
            "Ctrl+Й",
            "Ctrl+",
        ] {
            assert!(Hotkey::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn saving_keeps_thresholds_edited_by_hand() {
        let app = Settings {
            window: Interval::H1,
            x: 100,
            y: -20,
            always_on_top: false,
            ..Settings::default()
        };
        let edited = r#"{"comex_big_ratio": 2.5, "x": 1}"#;
        let text = Settings::file_after_change(Some(edited), &app).expect("файл исправен");
        let saved = Settings::parse(&text).expect("записанное читается");
        assert_eq!(saved.comex_big_ratio, 2.5);
        assert_eq!((saved.window, saved.x, saved.y), (Interval::H1, 100, -20));
        assert!(!saved.always_on_top);

        // Файла нет — пишутся настройки программы целиком.
        let text = Settings::file_after_change(None, &app).expect("нового файла");
        assert_eq!(Settings::parse(&text).expect("новый файл"), app);

        // Файл с ошибкой не перезаписывается.
        assert!(Settings::file_after_change(Some("{"), &app).is_err());
    }

    #[test]
    fn written_file_has_every_field_in_spec_order() {
        let text = Settings::default().to_json().expect("запись");
        let keys: Vec<&str> = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix('"'))
            .filter_map(|line| line.split('"').next())
            .collect();
        assert_eq!(
            keys,
            [
                "window",
                "x",
                "y",
                "always_on_top",
                "hotkey",
                "flat_price_pct_5m",
                "flat_price_pct_15m",
                "flat_price_pct_1h",
                "flat_oi_pct",
                "chase_premium_long_pct",
                "chase_premium_short_pct",
                "chase_funding_pct",
                "comex_big_ratio"
            ]
        );
    }
}
