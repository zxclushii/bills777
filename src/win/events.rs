//! События от фоновых потоков (Binance, Yahoo) к окну полоски. Отправить можно из любого
//! потока, обрабатываются они всегда в потоке окна.

use std::sync::mpsc::Sender;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::core::binance::Kline;
use crate::core::comex::Comex;
use crate::core::feed::FeedState;
use crate::core::interval::Interval;
use crate::core::market::History;

/// Щелчок по значку в трее.
pub const WM_APP_TRAY: u32 = WM_APP + 1;
/// В очереди появились события от фоновых потоков.
pub const WM_APP_WAKE: u32 = WM_APP + 2;
/// «Выход» из меню трея.
pub const WM_APP_EXIT: u32 = WM_APP + 3;

pub enum AppEvent {
    /// Связь с Binance изменилась.
    Feed(FeedState),
    /// История после подключения.
    History(Box<History>),
    /// Поток: свечи, изменившиеся с прошлой пачки, и mark price (ставка, время выплаты).
    Stream {
        klines: Vec<(Interval, Kline)>,
        mark: Option<(f64, i64)>,
    },
    /// Свежий замер OI: время Binance и значение.
    OpenInterest { time_ms: i64, value: f64 },
    /// Точки `openInterestHist`.
    OiPoints(Vec<(i64, f64)>),
    /// Живая премия (доля).
    PremiumNow(f64),
    /// Свечи премии окна: открытие и close (доля).
    PremiumKlines(Interval, Vec<(i64, f64)>),
    /// Выплаты фандинга: время и ставка (доля).
    Funding(Vec<(i64, f64)>),
    /// Yahoo ответил: объём COMEX и нормы.
    Comex(Box<Comex>),
    /// Yahoo не ответил или ответил не то.
    YahooFailed,
}

/// Способ отправить событие окну.
#[derive(Clone)]
pub struct Poster {
    sender: Sender<AppEvent>,
    /// Дескриптор окна числом: сам `HWND` нельзя передавать между потоками.
    window: isize,
}

impl Poster {
    pub fn new(sender: Sender<AppEvent>, window: HWND) -> Self {
        Self {
            sender,
            window: window.0 as isize,
        }
    }

    pub fn post(&self, event: AppEvent) {
        if self.sender.send(event).is_err() {
            return; // окно уже закрыто — получать событие некому
        }
        // SAFETY: PostMessageW допускает любой дескриптор, в том числе уже недействительный.
        // Неудачу не обрабатываем: событие лежит в очереди и уйдёт вместе со следующим.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.window as *mut _)),
                WM_APP_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}
