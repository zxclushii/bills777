//! Связь с Binance USDⓈ-M: комбинированный поток по WebSocket и REST — всё через системный
//! WinHTTP, как в shenlou (`win/services/prices.rs`). Наружу уходят лишь символ и параметры.
//!
//! Устройство. Поток `bills777-binance` держит состояние и сроки: переподключение с паузами,
//! сторож тишины, пачки потока для окна, опросы REST. Каждое соединение читает свой поток
//! `bills777-stream`: WinHttpWebSocketReceive в синхронном режиме блокирует, пока не придёт
//! сообщение, а прервать приём можно только закрытием сокета — по документации
//! WinHttpWebSocketReceive вызов WinHttpWebSocketClose из другого потока отменяет ожидающий
//! приём (ERROR_WINHTTP_OPERATION_CANCELLED). Дескрипторы закрывает сам читающий поток, забрав
//! сокет из общего места под замком, — закрытие и приём не встречаются на освобождённом
//! дескрипторе. REST-запросы по очереди выполняет поток `bills777-rest`: долгий ответ
//! не задерживает сторожей.
//!
//! Ping сервера и pong в ответ WinHTTP обрабатывает сам: приложение таких кадров не видит.

use std::ffi::c_void;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_OPERATION_CANCELLED, INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_DISABLE_COOKIES,
    WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET,
    WINHTTP_OPTION_WEB_SOCKET_CLOSE_TIMEOUT, WINHTTP_WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE,
    WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE, WINHTTP_WEB_SOCKET_BUFFER_TYPE,
    WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE, WINHTTP_WEB_SOCKET_SUCCESS_CLOSE_STATUS,
    WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE, WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
    WinHttpConnect, WinHttpOpenRequest, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpWebSocketClose, WinHttpWebSocketCompleteUpgrade,
    WinHttpWebSocketQueryCloseStatus, WinHttpWebSocketReceive,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::clock::utc_now_ms;
use super::events::{AppEvent, Poster};
use super::http::{self, Client, Handle, NetError, failed};
use super::log;
use crate::core::binance::{
    Kline, StreamEvent, funding_interval_ms, parse_funding_interval, parse_funding_rates,
    parse_klines, parse_open_interest, parse_open_interest_history, parse_premium_klines,
    parse_stream,
};
use crate::core::feed::{
    BLOCKED_RETRY_S, Backoff, FeedState, OI_STALE_S, REST_HOST, SILENCE_S, STREAM_HOST,
    STREAM_PATH, SYMBOL,
};
use crate::core::interval::{DAY_MS, Interval, MINUTE_MS};
use crate::core::market::History;

/// User-Agent запросов к Binance.
const AGENT: &str = "bills777";
/// Сколько ждать ответного кадра закрытия: выход не должен задерживаться (по умолчанию — 10 с).
const CLOSE_TIMEOUT_MS: u32 = 1000;
/// Сообщение длиннее — поток испорчен (свеча весит пару сотен байт).
const MAX_MESSAGE: usize = 1 << 20;
/// Пачки потока окну — не чаще: свечи приходят каждые 250 мс.
const BATCH: Duration = Duration::from_millis(250);
/// Текущий OI и живая премия (ТЗ, раздел 6).
const OI_EVERY: Duration = Duration::from_secs(5);
const PREMIUM_EVERY: Duration = Duration::from_secs(10);
/// Свечи премии закрытой свечи: сразу после закрытия и ещё раз позже — если первый ответ
/// опередил биржу.
const PREMIUM_KLINES_AFTER: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(20)];
/// Точка OI на новой границе публикуется с задержкой (10.12.2026 — не позже 75 с): ищем её
/// с 15 секунд после границы раз в 15 секунд.
const OI_POINT_FIRST: Duration = Duration::from_secs(15);
const OI_POINT_EVERY: Duration = Duration::from_secs(15);
/// Официальная ставка выплаты фандинга: через 5 секунд после выплаты, дальше раз в 30 секунд.
const FUNDING_FIRST: Duration = Duration::from_secs(5);
const FUNDING_EVERY: Duration = Duration::from_secs(30);
/// Дольше точку или выплату не ищем: до неё дотянется история после переподключения.
const CHASE_FOR: Duration = Duration::from_secs(10 * 60);
/// Точка или выплата «та самая», если её время не дальше минуты от ожидаемого.
const SAME_MOMENT_MS: i64 = MINUTE_MS;

// ---------- снаружи ----------

/// Связь с Binance из окна: запускается при старте и закрывается при выходе.
pub struct BinanceFeed {
    commands: Option<Sender<Message>>,
}

impl BinanceFeed {
    pub fn start(poster: Poster) -> Self {
        let (sender, receiver) = channel();
        let (jobs, queue) = channel();
        let results = sender.clone();
        let current = Arc::new(AtomicU64::new(0));
        let rest_current = Arc::clone(&current);
        let rest = thread::Builder::new()
            .name("bills777-rest".to_owned())
            .spawn(move || rest_loop(&queue, &results, &rest_current));
        if let Err(error) = rest {
            log::error("The Binance request thread did not start, no data", error);
            return Self { commands: None };
        }
        let controller = Controller::new(poster, sender.clone(), jobs, current);
        match thread::Builder::new()
            .name("bills777-binance".to_owned())
            .spawn(move || controller.run(&receiver))
        {
            Ok(_) => Self {
                commands: Some(sender),
            },
            Err(error) => {
                log::error("The Binance thread did not start, no data", error);
                Self { commands: None }
            }
        }
    }

    /// Выход: соединение закрывается кодом 1000, ждём этого не дольше полутора секунд.
    pub fn stop(&mut self) {
        let Some(commands) = self.commands.take() else {
            return;
        };
        let (done, closed) = channel();
        if commands.send(Message::Quit(done)).is_ok() {
            // Не дождались — выходим всё равно: соединение оборвёт сама система.
            let _ = closed.recv_timeout(Duration::from_millis(1500));
        }
    }
}

// ---------- сообщения управляющему потоку ----------

enum Message {
    /// Выход: закрыть соединение и ответить, когда закрыто.
    Quit(Sender<()>),
    Opened {
        generation: u64,
    },
    Text {
        generation: u64,
        text: String,
    },
    Ended {
        generation: u64,
        ending: Ending,
    },
    /// Запрос REST выполнен.
    Done {
        job: Job,
        result: Result<Reply, Failure>,
    },
}

/// Запрос REST.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    /// История после подключения номер `generation`.
    History {
        generation: u64,
    },
    OpenInterest,
    PremiumNow,
    PremiumKlines(Interval),
    /// Свежие точки `openInterestHist`.
    OiPoints,
    /// Свежие выплаты фандинга.
    Funding,
}

enum Reply {
    History(Box<History>),
    OpenInterest(i64, f64),
    PremiumNow(f64),
    PremiumKlines(Vec<(i64, f64)>),
    OiPoints(Vec<(i64, f64)>),
    Funding(Vec<(i64, f64)>),
}

/// Запрос REST не удался: статус сервера (если дело в нём) и что случилось.
#[derive(Debug)]
struct Failure {
    status: Option<u32>,
    text: String,
}

impl Failure {
    fn net(what: &str, error: &NetError) -> Self {
        Self {
            status: error.status(),
            text: format!("{what}: {error}"),
        }
    }
}

/// Чем кончилось соединение.
#[derive(Debug)]
enum Ending {
    /// Сервер прислал кадр закрытия с этим кодом (через сутки Binance закрывает сам).
    ServerClosed(u16),
    /// Рукопожатие или приём не удались.
    Net(NetError),
    /// Закрыла сама полоска.
    Cancelled,
    /// Сообщение длиннее разумного.
    TooLong,
    /// История по REST не загрузилась.
    History(Failure),
    /// Поток молчит дольше `SILENCE_S`.
    Silent,
    /// Свежего OI нет дольше `OI_STALE_S`.
    StaleOi,
}

impl Ending {
    /// 451 или 403 — Binance закрыт для этой сети.
    fn blocked(&self) -> Option<u32> {
        let status = match self {
            Self::Net(error) => error.status(),
            Self::History(failure) => failure.status,
            _ => None,
        };
        status.filter(|code| matches!(code, 451 | 403))
    }
}

impl fmt::Display for Ending {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ServerClosed(status) => {
                write!(formatter, "the server closed the connection ({status})")
            }
            Self::Net(error) => write!(formatter, "{error}"),
            Self::Cancelled => write!(formatter, "closed by bills777"),
            Self::TooLong => write!(formatter, "message too long"),
            Self::History(failure) => write!(formatter, "history: {}", failure.text),
            Self::Silent => write!(formatter, "no data for {SILENCE_S} s"),
            Self::StaleOi => write!(formatter, "no fresh open interest for {OI_STALE_S} s"),
        }
    }
}

// ---------- REST ----------

/// Поток запросов REST: выполняет их по очереди, пока окно не закроет очередь. `current` —
/// номер текущего соединения: история прежних, ждущая в очереди, не запрашивается.
fn rest_loop(queue: &Receiver<Job>, results: &Sender<Message>, current: &AtomicU64) {
    let mut client: Option<Client> = None;
    for job in queue {
        if let Job::History { generation } = job
            && generation != current.load(Ordering::Relaxed)
        {
            let skipped = Err(Failure {
                status: None,
                text: format!("history of connection {generation} skipped: it is closed"),
            });
            if results
                .send(Message::Done {
                    job,
                    result: skipped,
                })
                .is_err()
            {
                return; // управляющий поток завершён
            }
            continue;
        }
        let result = match &client {
            Some(client) => run_job(client, job),
            None => match Client::new(AGENT, REST_HOST) {
                Ok(created) => run_job(client.insert(created), job),
                Err(error) => Err(Failure::net("opening the session", &error)),
            },
        };
        if results.send(Message::Done { job, result }).is_err() {
            return; // управляющий поток завершён
        }
    }
}

fn run_job(client: &Client, job: Job) -> Result<Reply, Failure> {
    Ok(match job {
        Job::History { .. } => Reply::History(Box::new(history(client)?)),
        Job::OpenInterest => {
            let (time, value) = open_interest(client)?;
            Reply::OpenInterest(time, value)
        }
        Job::PremiumNow => Reply::PremiumNow(premium_now(client)?),
        Job::PremiumKlines(interval) => Reply::PremiumKlines(fetch(
            client,
            "premiumIndexKlines",
            &format!(
                "/fapi/v1/premiumIndexKlines?symbol={SYMBOL}&interval={}&limit=3",
                interval.binance()
            ),
            parse_premium_klines,
        )?),
        // Точки самого короткого периода: на его сетке лежат границы всех окон.
        Job::OiPoints => Reply::OiPoints(fetch(
            client,
            "openInterestHist",
            &format!(
                "/futures/data/openInterestHist?symbol={SYMBOL}&period={}&limit=3",
                Interval::FINEST.binance()
            ),
            parse_open_interest_history,
        )?),
        Job::Funding => Reply::Funding(fetch(
            client,
            "fundingRate",
            &format!("/fapi/v1/fundingRate?symbol={SYMBOL}&limit=3"),
            parse_funding_rates,
        )?),
    })
}

/// GET `path` и разбор ответа; `what` — имя запроса для ошибки.
fn fetch<T>(
    client: &Client,
    what: &str,
    path: &str,
    parse: fn(&str, &str) -> anyhow::Result<T>,
) -> Result<T, Failure> {
    let body = client
        .get(path)
        .map_err(|error| Failure::net(what, &error))?;
    parse(&body, what).map_err(|error| Failure {
        status: None,
        text: format!("{error:#}"),
    })
}

fn open_interest(client: &Client) -> Result<(i64, f64), Failure> {
    fetch(
        client,
        "openInterest",
        &format!("/fapi/v1/openInterest?symbol={SYMBOL}"),
        parse_open_interest,
    )
}

/// Живая премия: close текущей 1m-свечи премии.
fn premium_now(client: &Client) -> Result<f64, Failure> {
    let what = "premiumIndexKlines 1m";
    let klines = fetch(
        client,
        what,
        &format!("/fapi/v1/premiumIndexKlines?symbol={SYMBOL}&interval=1m&limit=1"),
        parse_premium_klines,
    )?;
    klines
        .last()
        .map(|(_, close)| *close)
        .ok_or_else(|| Failure {
            status: None,
            text: format!("{what}: empty list"),
        })
}

/// Всё, что нужно полоске после подключения (ТЗ, раздел 6): свечи, премии и точки OI всех трёх
/// окон, выплаты фандинга за сутки с запасом, текущий OI и живая премия.
fn history(client: &Client) -> Result<History, Failure> {
    let hours = fetch(
        client,
        "fundingInfo",
        "/fapi/v1/fundingInfo",
        parse_funding_interval,
    )?;
    let mut history = History::default();
    for interval in Interval::ALL {
        let index = interval.index();
        let (code, bars) = (interval.binance(), interval.bars());
        history.klines[index] = fetch(
            client,
            "klines",
            &format!("/fapi/v1/klines?symbol={SYMBOL}&interval={code}&limit={bars}"),
            parse_klines,
        )?;
        history.premiums[index] = fetch(
            client,
            "premiumIndexKlines",
            &format!("/fapi/v1/premiumIndexKlines?symbol={SYMBOL}&interval={code}&limit={bars}"),
            parse_premium_klines,
        )?;
        history.oi_points.extend(fetch(
            client,
            "openInterestHist",
            &format!("/futures/data/openInterestHist?symbol={SYMBOL}&period={code}&limit={bars}"),
            parse_open_interest_history,
        )?);
    }
    // Лента 1h — сутки; выплат за сутки — 24 / интервал, и ещё несколько до её начала.
    let payouts = DAY_MS / funding_interval_ms(hours) + 3;
    history.funding = fetch(
        client,
        "fundingRate",
        &format!("/fapi/v1/fundingRate?symbol={SYMBOL}&limit={payouts}"),
        parse_funding_rates,
    )?;
    history.oi_sample = open_interest(client)?;
    history.premium_now = premium_now(client)?;
    Ok(history)
}

// ---------- управляющий поток ----------

/// Общее для управляющего и читающего потоков: открытый сокет и знак «закрывайся».
#[derive(Default)]
struct Link {
    socket: Option<Socket>,
    cancelled: bool,
}

/// Дескриптор сокета WinHTTP числом-указателем.
#[derive(Clone, Copy)]
struct Socket(*mut c_void);

// SAFETY: дескриптор WinHTTP — значение, которое WinHTTP принимает из любого потока; закрытие
// и приём на нём разводит замок `Link` (см. `cancel` и `read`).
unsafe impl Send for Socket {}

fn lock(link: &Mutex<Link>) -> MutexGuard<'_, Link> {
    // Замок «отравлен», только если поток упал, держа его; данные в нём — два поля без
    // промежуточных состояний, ими можно пользоваться и дальше.
    link.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Отменяет соединение: читающий поток закончит сам, как только вернётся приём.
fn cancel(link: &Mutex<Link>) {
    let mut link = lock(link);
    link.cancelled = true;
    if let Some(socket) = link.socket {
        // SAFETY: сокет открыт — читающий поток закрывает дескриптор, только забрав его из `link`
        // под этим же замком, а замок у нас.
        let code = unsafe {
            WinHttpWebSocketClose(
                socket.0,
                WINHTTP_WEB_SOCKET_SUCCESS_CLOSE_STATUS.0 as u16,
                None,
                0,
            )
        };
        // Не 0 — соединение уже оборвано: приём вернётся с ошибкой и без нас.
        if code != 0 {
            log::write(format!("Binance: connection closing — code {code}."));
        }
    }
}

/// Соединение, которое сейчас читает свой поток.
struct Live {
    generation: u64,
    link: Arc<Mutex<Link>>,
    /// Когда открылся сокет (`None` — ещё подключаемся).
    opened: Option<Instant>,
    last_data: Instant,
    /// История этого соединения пришла.
    loaded: bool,
    /// Последний свежий OI — из истории или опроса.
    last_oi: Instant,
    /// Непонятное сообщение уже записано в журнал.
    odd_reported: bool,
}

/// Последнее из потока: свечи окон и mark price (ставка, время выплаты).
#[derive(Clone, Copy, Default, PartialEq)]
struct Batch {
    klines: [Option<Kline>; Interval::COUNT],
    mark: Option<(f64, i64)>,
}

/// Догоняем то, что Binance публикует с задержкой: точку OI или ставку выплаты на момент
/// `target_ms`.
#[derive(Clone, Copy)]
struct Chase {
    target_ms: i64,
    next: Instant,
    until: Instant,
}

impl Chase {
    fn new(target_ms: i64, now: Instant, first: Duration) -> Self {
        Self {
            target_ms,
            next: now + first,
            until: now + CHASE_FOR,
        }
    }

    fn found(&self, times: impl IntoIterator<Item = i64>) -> bool {
        times
            .into_iter()
            .any(|time| (time - self.target_ms).abs() <= SAME_MOMENT_MS)
    }
}

/// Опросы REST, пока связь есть.
#[derive(Default)]
struct Polls {
    oi: Option<Instant>,
    premium: Option<Instant>,
    /// Когда спросить свечи премии окна (после закрытия свечи).
    premium_klines: [Vec<Instant>; Interval::COUNT],
    oi_point: Option<Chase>,
    funding: Option<Chase>,
    /// Последнее начало свечи окна из истории или потока: по его смене видно закрытие свечи —
    /// по часам биржи, а не компьютера.
    last_open: [Option<i64>; Interval::COUNT],
    /// Время следующей выплаты по потоку: сдвинулось вперёд — выплата состоялась.
    next_funding: Option<i64>,
}

struct Controller {
    poster: Poster,
    /// Для читающих потоков: они пишут в тот же канал.
    sender: Sender<Message>,
    jobs: Sender<Job>,
    /// Запросы в очереди или в работе: такой же второй не ставится.
    busy: Vec<Job>,
    generation: u64,
    live: Option<Live>,
    retry_at: Option<Instant>,
    backoff: Backoff,
    state: FeedState,
    /// Пришло из потока с прошлой пачки.
    batch: Batch,
    /// Последнее отправленное окну: неизменное не шлётся.
    sent: Batch,
    /// Последнее из потока вообще — чтобы вернуть поверх только что пришедшей истории.
    latest: Batch,
    batch_at: Option<Instant>,
    last_batch: Option<Instant>,
    polls: Polls,
    /// Опросы, неудача которых уже в журнале: до успеха не пишем снова.
    failing: Vec<Job>,
    /// Номер текущего соединения — для потока REST.
    current: Arc<AtomicU64>,
}

impl Controller {
    fn new(
        poster: Poster,
        sender: Sender<Message>,
        jobs: Sender<Job>,
        current: Arc<AtomicU64>,
    ) -> Self {
        Self {
            poster,
            sender,
            jobs,
            busy: Vec::new(),
            generation: 0,
            live: None,
            retry_at: None,
            backoff: Backoff::default(),
            state: FeedState::Connecting {
                after_failure: false,
            },
            batch: Batch::default(),
            sent: Batch::default(),
            latest: Batch::default(),
            batch_at: None,
            last_batch: None,
            polls: Polls::default(),
            failing: Vec::new(),
            current,
        }
    }

    fn run(mut self, receiver: &Receiver<Message>) {
        self.connect("start");
        loop {
            let message = match self.next_deadline() {
                Some(deadline) => {
                    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    {
                        Ok(message) => Some(message),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                None => match receiver.recv() {
                    Ok(message) => Some(message),
                    Err(_) => return,
                },
            };
            match message {
                Some(Message::Quit(done)) => {
                    self.drop_live("exit");
                    // Окно может уже не ждать ответа — тогда и сообщать некому.
                    let _ = done.send(());
                    return;
                }
                Some(message) => self.handle(message),
                None => {}
            }
            self.run_due(Instant::now());
        }
    }

    fn online(&self) -> bool {
        self.state == FeedState::Online
    }

    fn next_deadline(&self) -> Option<Instant> {
        let live = self.live.as_ref();
        let watchdog = live.and_then(|live| {
            live.opened
                .map(|_| live.last_data + Duration::from_secs(SILENCE_S))
        });
        let stale = live
            .filter(|live| live.loaded)
            .map(|live| live.last_oi + Duration::from_secs(OI_STALE_S));
        let mut deadlines = vec![self.retry_at, self.batch_at, watchdog, stale];
        if self.online() {
            let polls = &self.polls;
            deadlines.extend([
                polls.oi,
                polls.premium,
                polls.oi_point.map(|chase| chase.next),
                polls.funding.map(|chase| chase.next),
            ]);
            deadlines.extend(
                polls
                    .premium_klines
                    .iter()
                    .flat_map(|times| times.iter().copied().map(Some)),
            );
        }
        deadlines.into_iter().flatten().min()
    }

    fn handle(&mut self, message: Message) {
        let now = Instant::now();
        match message {
            Message::Opened { generation } => {
                if let Some(live) = self.live_mut(generation) {
                    live.opened = Some(now);
                    live.last_data = now;
                    log::write("Binance: stream open.");
                    self.check_online(now);
                }
            }
            Message::Text { generation, text } => self.text(generation, &text, now),
            Message::Ended { generation, ending } => {
                if self.live_mut(generation).is_none() {
                    return; // старое соединение: о нём уже позаботились
                }
                let lived = self
                    .live
                    .take()
                    .and_then(|live| live.opened)
                    .map(|opened| now.duration_since(opened));
                match lived {
                    Some(lived) => log::write(format!(
                        "Binance: the stream lived {}; {ending}.",
                        duration_text(lived)
                    )),
                    None => log::write(format!("Binance: did not connect — {ending}.")),
                }
                self.schedule_retry(&ending, lived.unwrap_or_default());
            }
            Message::Done { job, result } => {
                self.busy.retain(|busy| *busy != job);
                self.done(job, result, now);
            }
            Message::Quit(_) => {} // разобран в `run`
        }
    }

    fn text(&mut self, generation: u64, text: &str, now: Instant) {
        let Some(live) = self.live_mut(generation) else {
            return;
        };
        live.last_data = now;
        let event = match parse_stream(text) {
            Ok(event) => event,
            Err(error) => {
                if !live.odd_reported {
                    live.odd_reported = true;
                    log::error("Binance: an odd stream message", format!("{error:#}"));
                }
                return;
            }
        };
        match event {
            Some(StreamEvent::Kline(interval, kline)) => {
                let index = interval.index();
                if let Some(last) = self.polls.last_open[index]
                    && kline.open_ms > last
                {
                    self.candle_closed(interval, kline.open_ms, now);
                }
                let last = self.polls.last_open[index].get_or_insert(kline.open_ms);
                *last = (*last).max(kline.open_ms);
                self.batch.klines[index] = Some(kline);
                self.latest.klines[index] = Some(kline);
            }
            Some(StreamEvent::Mark {
                rate,
                next_funding_ms,
            }) => {
                if let Some(previous) = self.polls.next_funding
                    && next_funding_ms - previous > SAME_MOMENT_MS
                {
                    // Выплата в `previous` состоялась: ждём её официальную ставку.
                    self.polls.funding = Some(Chase::new(previous, now, FUNDING_FIRST));
                }
                self.polls.next_funding = Some(next_funding_ms);
                self.batch.mark = Some((rate, next_funding_ms));
                self.latest.mark = Some((rate, next_funding_ms));
            }
            None => return,
        }
        if self.batch_at.is_none() {
            let earliest = self.last_batch.map_or(now, |last| last + BATCH);
            self.batch_at = Some(earliest.max(now));
        }
    }

    /// Свеча окна закрылась на бирже — началась `open_ms`: её премия и OI на границе. Граница
    /// любого окна — граница самого короткого, так что точку OI ловим по нему одному.
    fn candle_closed(&mut self, interval: Interval, open_ms: i64, now: Instant) {
        self.polls.premium_klines[interval.index()] = PREMIUM_KLINES_AFTER
            .iter()
            .map(|after| now + *after)
            .collect();
        if interval == Interval::FINEST {
            self.polls.oi_point = Some(Chase::new(open_ms, now, OI_POINT_FIRST));
        }
    }

    fn done(&mut self, job: Job, result: Result<Reply, Failure>, now: Instant) {
        let reply = match result {
            Ok(reply) => {
                self.failing.retain(|failing| *failing != job);
                reply
            }
            Err(failure) => {
                if let Job::History { generation } = job {
                    if self.live_mut(generation).is_some() {
                        let lived = self.drop_live("the history did not load");
                        self.schedule_retry(&Ending::History(failure), lived);
                    }
                } else if !self.failing.contains(&job) {
                    // Опрос повторится сам; если связь пропала совсем, это увидят сторожа.
                    self.failing.push(job);
                    log::error("Binance: a request failed", failure.text);
                }
                return;
            }
        };
        match reply {
            Reply::History(history) => {
                let Job::History { generation } = job else {
                    return;
                };
                let Some(live) = self.live_mut(generation) else {
                    return; // история старого соединения
                };
                live.loaded = true;
                live.last_oi = now;
                for interval in Interval::ALL {
                    let index = interval.index();
                    if let Some(last) = history.klines[index].last() {
                        let known = self.polls.last_open[index].get_or_insert(last.open_ms);
                        *known = (*known).max(last.open_ms);
                    }
                }
                self.poster.post(AppEvent::History(history));
                // История заменила свечи целиком; то, что поток прислал свежее, — поверх неё.
                self.post_stream(self.latest);
                self.check_online(now);
            }
            Reply::OpenInterest(time_ms, value) => {
                if let Some(live) = self.live.as_mut() {
                    live.last_oi = now;
                }
                self.poster.post(AppEvent::OpenInterest { time_ms, value });
            }
            Reply::PremiumNow(premium) => self.poster.post(AppEvent::PremiumNow(premium)),
            Reply::PremiumKlines(klines) => {
                if let Job::PremiumKlines(interval) = job {
                    self.poster.post(AppEvent::PremiumKlines(interval, klines));
                }
            }
            Reply::OiPoints(points) => {
                if self
                    .polls
                    .oi_point
                    .is_some_and(|chase| chase.found(points.iter().map(|(time, _)| *time)))
                {
                    self.polls.oi_point = None;
                }
                self.poster.post(AppEvent::OiPoints(points));
            }
            Reply::Funding(payouts) => {
                if self
                    .polls
                    .funding
                    .is_some_and(|chase| chase.found(payouts.iter().map(|(time, _)| *time)))
                {
                    self.polls.funding = None;
                }
                self.poster.post(AppEvent::Funding(payouts));
            }
        }
    }

    /// Поток открыт и история пришла — связь есть.
    fn check_online(&mut self, now: Instant) {
        let ready = self
            .live
            .as_ref()
            .is_some_and(|live| live.opened.is_some() && live.loaded);
        if ready && !self.online() {
            self.polls.oi = Some(now + OI_EVERY);
            self.polls.premium = Some(now + PREMIUM_EVERY);
            self.set_state(FeedState::Online);
        }
    }

    fn run_due(&mut self, now: Instant) {
        if self.retry_at.is_some_and(|at| at <= now) {
            self.connect("retry");
        }
        if self.batch_at.is_some_and(|at| at <= now) {
            self.batch_at = None;
            let batch = std::mem::take(&mut self.batch);
            if self.post_stream(batch) {
                self.last_batch = Some(now);
            }
        }
        if let Some(live) = &self.live {
            let silent = live
                .opened
                .is_some_and(|_| now.duration_since(live.last_data).as_secs() >= SILENCE_S);
            let stale = live.loaded && now.duration_since(live.last_oi).as_secs() >= OI_STALE_S;
            if silent || stale {
                let (why, ending) = if silent {
                    ("no data", Ending::Silent)
                } else {
                    ("no fresh open interest", Ending::StaleOi)
                };
                let lived = self.drop_live(why);
                self.schedule_retry(&ending, lived);
            }
        }
        if self.online() {
            self.run_polls(now);
        }
    }

    fn run_polls(&mut self, now: Instant) {
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if due(self.polls.oi) {
            self.polls.oi = Some(now + OI_EVERY);
            self.enqueue(Job::OpenInterest);
        }
        if due(self.polls.premium) {
            self.polls.premium = Some(now + PREMIUM_EVERY);
            self.enqueue(Job::PremiumNow);
        }
        for interval in Interval::ALL {
            let times = &mut self.polls.premium_klines[interval.index()];
            let before = times.len();
            times.retain(|at| *at > now);
            if times.len() < before {
                self.enqueue(Job::PremiumKlines(interval));
            }
        }
        if let Some(chase) = &mut self.polls.oi_point
            && chase.next <= now
        {
            if now >= chase.until {
                self.polls.oi_point = None;
            } else {
                chase.next = now + OI_POINT_EVERY;
                self.enqueue(Job::OiPoints);
            }
        }
        if let Some(chase) = &mut self.polls.funding
            && chase.next <= now
        {
            if now >= chase.until {
                self.polls.funding = None;
            } else {
                chase.next = now + FUNDING_EVERY;
                self.enqueue(Job::Funding);
            }
        }
    }

    /// Шлёт окну то из пачки, что изменилось с прошлого раза. `true` — было что слать.
    fn post_stream(&mut self, batch: Batch) -> bool {
        let mut klines = Vec::new();
        for interval in Interval::ALL {
            let index = interval.index();
            if let Some(kline) = batch.klines[index]
                && self.sent.klines[index] != Some(kline)
            {
                self.sent.klines[index] = Some(kline);
                klines.push((interval, kline));
            }
        }
        let mark = batch.mark.filter(|mark| self.sent.mark != Some(*mark));
        if mark.is_some() {
            self.sent.mark = mark;
        }
        if klines.is_empty() && mark.is_none() {
            return false;
        }
        self.poster.post(AppEvent::Stream { klines, mark });
        true
    }

    fn enqueue(&mut self, job: Job) {
        if self.busy.contains(&job) {
            return; // такой же ещё не выполнен: второй ничего не добавит
        }
        if self.jobs.send(job).is_ok() {
            self.busy.push(job);
        }
    }

    /// Новое соединение: поток и история; прежнее закрывается.
    fn connect(&mut self, why: &str) {
        self.drop_live(why);
        self.retry_at = None;
        self.generation += 1;
        let generation = self.generation;
        self.current.store(generation, Ordering::Relaxed);
        let link = Arc::new(Mutex::new(Link::default()));
        let (reader_link, sender) = (Arc::clone(&link), self.sender.clone());
        let spawned = thread::Builder::new()
            .name("bills777-stream".to_owned())
            .spawn(move || read(generation, &reader_link, &sender));
        if let Err(error) = spawned {
            log::error("The Binance stream thread did not start", error);
            self.schedule_retry(&Ending::Cancelled, Duration::ZERO);
            return;
        }
        let now = Instant::now();
        self.live = Some(Live {
            generation,
            link,
            opened: None,
            last_data: now,
            loaded: false,
            last_oi: now,
            odd_reported: false,
        });
        // История заново: всё, что пропущено без связи, придёт с ней. Свечи прежнего
        // соединения поверх неё не кладутся: последнее, что оно видело, у прошлых свечей
        // уже устарело, а история их заменяет целиком.
        self.sent = Batch::default();
        self.batch = Batch::default();
        self.latest = Batch::default();
        self.batch_at = None;
        self.enqueue(Job::History { generation });
        // «Binance недоступен» держится и во время новой попытки: мигать «нет связи» незачем.
        match self.state {
            FeedState::Blocked { .. }
            | FeedState::Connecting {
                after_failure: false,
            } => {}
            _ => self.set_state(FeedState::Connecting {
                after_failure: true,
            }),
        }
    }

    /// Закрывает текущее соединение. Возвращает, сколько оно прожило открытым.
    fn drop_live(&mut self, why: &str) -> Duration {
        let Some(live) = self.live.take() else {
            return Duration::ZERO;
        };
        cancel(&live.link);
        let lived = live
            .opened
            .map(|opened| opened.elapsed())
            .unwrap_or_default();
        if live.opened.is_some() {
            log::write(format!(
                "Binance: the stream lived {}; closed by bills777: {why}.",
                duration_text(lived)
            ));
        }
        lived
    }

    /// Пауза перед следующей попыткой. 451 и 403 — Binance недоступен из этой сети:
    /// пробуем раз в 5 минут.
    fn schedule_retry(&mut self, ending: &Ending, lived: Duration) {
        let (delay, state) = match ending.blocked() {
            Some(code) => {
                self.backoff.reset();
                (BLOCKED_RETRY_S, FeedState::Blocked { code })
            }
            None => {
                let delay = self.backoff.next_delay_s(lived.as_secs());
                let retry_at_utc_ms = utc_now_ms() + (delay * 1000) as i64;
                (delay, FeedState::Offline { retry_at_utc_ms })
            }
        };
        self.retry_at = Some(Instant::now() + Duration::from_secs(delay));
        self.polls.oi = None;
        self.polls.premium = None;
        self.set_state(state);
    }

    fn live_mut(&mut self, generation: u64) -> Option<&mut Live> {
        self.live
            .as_mut()
            .filter(|live| live.generation == generation)
    }

    fn set_state(&mut self, state: FeedState) {
        if self.state != state {
            self.state = state;
            self.poster.post(AppEvent::Feed(state));
        }
    }
}

/// "45 s", "12 min 5 s", "3 h 12 min".
fn duration_text(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, s) => format!("{s} s"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

// ---------- соединение ----------

/// Открытое соединение. Поля закрываются в порядке объявления: сокет, затем соединение и сессия.
struct Connection {
    socket: Handle,
    _connect: Handle,
    _session: Handle,
}

/// Рукопожатие WebSocket: GET с просьбой о переходе, ответ 101, сокет.
fn open() -> Result<Connection, NetError> {
    let session = http::open_session(AGENT)?;
    // SAFETY: все дескрипторы открыты здесь же и живут до конца функции или переходят в результат;
    // строки и буферы живут дольше вызовов.
    unsafe {
        let connect = Handle::new(
            WinHttpConnect(
                session.0,
                &HSTRING::from(STREAM_HOST),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ),
            "connection",
        )?;
        let request = Handle::new(
            WinHttpOpenRequest(
                connect.0,
                w!("GET"),
                &HSTRING::from(STREAM_PATH),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ),
            "request",
        )?;
        // Куки потоку ни к чему. Не отключились — Binance их на поток и не ставит.
        let _ = WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&WINHTTP_DISABLE_COOKIES.to_ne_bytes()),
        );
        WinHttpSetOption(Some(request.0), WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET, None)
            .map_err(failed("WebSocket upgrade"))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .map_err(failed("sending the request"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(failed("response"))?;
        let status = http::status_code(&request)?;
        if status != 101 {
            return Err(NetError::Status(status));
        }
        let socket = Handle::new(
            WinHttpWebSocketCompleteUpgrade(request.0, None),
            "opening the socket",
        )?;
        // Ответного кадра при закрытии ждём недолго: иначе выход задержится до 10 секунд.
        // Не задалось — подождём стандартные 10 секунд, только и всего.
        let _ = WinHttpSetOption(
            Some(socket.0),
            WINHTTP_OPTION_WEB_SOCKET_CLOSE_TIMEOUT,
            Some(&CLOSE_TIMEOUT_MS.to_ne_bytes()),
        );
        Ok(Connection {
            socket,
            _connect: connect,
            _session: session,
        })
    }
}

/// Читающий поток одного соединения: подключается, читает до конца и сообщает, чем кончилось.
fn read(generation: u64, link: &Mutex<Link>, sender: &Sender<Message>) {
    let ending = match open() {
        Err(error) => Ending::Net(error),
        Ok(connection) => {
            let socket = Socket(connection.socket.0);
            {
                let mut shared = lock(link);
                if shared.cancelled {
                    // Пока подключались, соединение стало ненужным: закрываем его сразу.
                    drop(shared);
                    close(socket);
                    return;
                }
                shared.socket = Some(socket);
            }
            // Отправка не удалась — управляющий поток завершён, читать некому.
            if sender.send(Message::Opened { generation }).is_err() {
                lock(link).socket = None;
                close(socket);
                return;
            }
            let ending = receive(socket, generation, sender);
            // Сокет забираем из общего места: дальше закрывать его будем только мы.
            let cancelled = {
                let mut shared = lock(link);
                shared.socket = None;
                shared.cancelled
            };
            if cancelled {
                Ending::Cancelled
            } else {
                // Сервер закрыл или связь оборвалась: отвечаем закрытием, если ещё есть кому.
                close(socket);
                ending
            }
            // `connection` закрывает дескрипторы здесь.
        }
    };
    // Управляющий поток мог уже завершиться — тогда сообщать некому.
    let _ = sender.send(Message::Ended { generation, ending });
}

/// Закрытие с кодом 1000. Ошибка значит, что соединение уже оборвано, — закрывать нечего.
fn close(socket: Socket) {
    // SAFETY: сокет открыт: его дескриптор закроется только после этого вызова.
    let _ = unsafe {
        WinHttpWebSocketClose(
            socket.0,
            WINHTTP_WEB_SOCKET_SUCCESS_CLOSE_STATUS.0 as u16,
            None,
            0,
        )
    };
}

/// Читает сообщения, склеивая их из кусков, пока соединение не кончится.
fn receive(socket: Socket, generation: u64, sender: &Sender<Message>) -> Ending {
    let mut buffer = vec![0u8; 16 * 1024];
    let mut message: Vec<u8> = Vec::new();
    loop {
        let mut read: u32 = 0;
        let mut kind = WINHTTP_WEB_SOCKET_BUFFER_TYPE::default();
        // SAFETY: буфер живёт дольше вызова, его длина передана; сокет открыт (см. `read`).
        let code = unsafe {
            WinHttpWebSocketReceive(
                socket.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut read,
                &mut kind,
            )
        };
        if code == ERROR_WINHTTP_OPERATION_CANCELLED {
            return Ending::Cancelled;
        }
        if code != 0 {
            return Ending::Net(NetError::WinHttp {
                stage: "receiving",
                code,
            });
        }
        let part = &buffer[..(read as usize).min(buffer.len())];
        match kind {
            WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE
            | WINHTTP_WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE => {
                message.extend_from_slice(part);
                if message.len() > MAX_MESSAGE {
                    return Ending::TooLong;
                }
            }
            WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE
            | WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE => {
                message.extend_from_slice(part);
                let text = String::from_utf8_lossy(&message).into_owned();
                message.clear();
                if sender.send(Message::Text { generation, text }).is_err() {
                    return Ending::Cancelled; // управляющий поток завершён
                }
            }
            WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE => {
                return Ending::ServerClosed(close_status(socket));
            }
            _ => {}
        }
    }
}

/// Код, с которым сервер закрыл соединение; 0 — неизвестен.
fn close_status(socket: Socket) -> u16 {
    let mut status: u16 = 0;
    let mut reason = [0u8; 123];
    let mut consumed: u32 = 0;
    // SAFETY: буфер причины живёт дольше вызова, его длина передана; сокет открыт.
    let code = unsafe {
        WinHttpWebSocketQueryCloseStatus(
            socket.0,
            &mut status,
            Some(reason.as_mut_ptr().cast()),
            reason.len() as u32,
            &mut consumed,
        )
    };
    if code == 0 { status } else { 0 }
}
