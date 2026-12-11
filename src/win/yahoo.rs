//! Объём COMEX с Yahoo (неофициальный API, как в xau_snapshot.py): 5-минутные бары GC=F
//! за 10 дней раз в минуту. Ответ разбирает `core::yahoo`, окна и нормы считает `core::comex`.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};

use super::clock::utc_now_ms;
use super::events::{AppEvent, Poster};
use super::http::Client;
use super::log;
use crate::core::comex::Comex;
use crate::core::yahoo::{Chart, parse_chart};

const HOST: &str = "query1.finance.yahoo.com";
const PATH: &str = "/v8/finance/chart/GC=F?interval=5m&range=10d";
/// User-Agent браузера: на запрос без него Yahoo при проверке ответил 429. Ничего
/// о пользователе в этой строке нет.
const AGENT: &str = "Mozilla/5.0";
/// Раз в минуту (ТЗ, раздел 6); после неудачи — через 15 секунд.
const EVERY: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(15);

pub struct YahooFeed {
    /// Закрытие канала — знак потоку выйти.
    quit: Option<Sender<()>>,
}

impl YahooFeed {
    pub fn start(poster: Poster) -> Self {
        let (quit, wait) = channel();
        match thread::Builder::new()
            .name("bills777-yahoo".to_owned())
            .spawn(move || run(&poster, &wait))
        {
            Ok(_) => Self { quit: Some(quit) },
            Err(error) => {
                log::error("The Yahoo thread did not start, no COMEX volume", error);
                Self { quit: None }
            }
        }
    }

    /// Выход: поток заканчивает после текущего запроса. Ждать его незачем — записывать нечего.
    pub fn stop(&mut self) {
        drop(self.quit.take());
    }
}

fn run(poster: &Poster, wait: &Receiver<()>) {
    let mut client: Option<Client> = None;
    // Последняя ошибка в журнале: одна и та же раз в 15 секунд журнал бы забила.
    let mut reported: Option<String> = None;
    loop {
        let pause = match fetch(&mut client) {
            Ok(chart) => {
                if reported.take().is_some() {
                    log::write("Yahoo: answering again.");
                }
                poster.post(AppEvent::Comex(Box::new(Comex::new(chart, utc_now_ms()))));
                EVERY
            }
            Err(error) => {
                let text = format!("{error:#}");
                if reported.as_deref() != Some(text.as_str()) {
                    log::error("Yahoo: COMEX volume", &text);
                    reported = Some(text);
                }
                poster.post(AppEvent::YahooFailed);
                RETRY
            }
        };
        match wait.recv_timeout(pause) {
            Err(RecvTimeoutError::Timeout) => {}
            // Выход: канал закрыт (или кто-то прислал знак — тоже выход).
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn fetch(client: &mut Option<Client>) -> Result<Chart> {
    let client = match client {
        Some(client) => client,
        None => client.insert(
            Client::new(AGENT, HOST).with_context(|| format!("opening a session to {HOST}"))?,
        ),
    };
    let body = client
        .get(PATH)
        .with_context(|| format!("GET {HOST}{PATH}"))?;
    parse_chart(&body)
}
