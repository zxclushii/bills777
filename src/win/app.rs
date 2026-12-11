//! Окно полоски и всё, что его связывает: события фоновых потоков, вид, отрисовка, мышь,
//! место на экране, сочетание клавиш и значок в трее. Окно никогда не становится активным:
//! фокус остаётся у терминала (ТЗ, раздел 8).
//!
//! Всё состояние живёт в потоке окна. Обработчик сообщения берёт его на время работы;
//! сообщение, пришедшее изнутри другого обработчика (система шлёт их из `SetWindowPos`,
//! `ReleaseCapture`, `DestroyWindow`), уходит в обработку по умолчанию.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromRect, ScreenToClient, ValidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow,
    MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, ReleaseCapture,
    SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, UnregisterHotKey, VK_F1,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowRect, HTCLIENT, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IDC_ARROW, IDC_CROSS,
    IDC_HAND, KillTimer, LoadCursorW, MA_NOACTIVATE, MONITORINFOF_PRIMARY, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SPI_SETWORKAREA, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetCursor, SetTimer,
    SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CAPTURECHANGED, WM_CLOSE,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_ERASEBKGND, WM_HOTKEY,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use super::binance::BinanceFeed;
use super::clock::{self, utc_now_ms};
use super::events::{AppEvent, Poster, WM_APP_EXIT, WM_APP_TRAY, WM_APP_WAKE};
use super::painter::{Drawn, Painter};
use super::paths::Paths;
use super::saver::{self, Loaded, Saver};
use super::tray::{self, Command, Tray};
use super::yahoo::YahooFeed;
use super::{autostart, dwm, log, render};
use crate::core::comex::Comex;
use crate::core::fade::{ColorFade, VERDICT_FADE_MS};
use crate::core::feed::FeedState;
use crate::core::geometry::Color;
use crate::core::interval::MINUTE_MS;
use crate::core::layout::{self, Zone};
use crate::core::market::Market;
use crate::core::placement::{self, Bounds, Monitor};
use crate::core::settings::{self, Settings};
use crate::core::view::{self, Inputs, Thresholds, View};

const STRIP_CLASS: PCWSTR = w!("bills777.Strip");
/// Отсчёт «повтор через N с»: срабатывает, когда меняется число.
const TIMER_TICK: usize = 1;
/// Кадры смены фона вердикта.
const TIMER_FADE: usize = 2;
const FADE_FRAME_MS: u32 = 15;
const HOTKEY_TOGGLE: i32 = 1;
/// Yahoo «молчит», если последняя попытка не удалась, а удачной не было дольше этого:
/// одна потерянная минута ещё не повод прятать объём.
const YAHOO_SILENT_MS: i64 = 3 * MINUTE_MS;

// Номер F1 в настройках совпадает с системным: F2–F24 считаются от него.
const _: () = assert!(settings::VK_F1 == VK_F1.0 as u32);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static STRIP_WINDOW: Cell<isize> = const { Cell::new(0) };
    /// Сообщение «панель задач перезапустилась»: после него значок в трее возвращают.
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

/// Запускает полоску и крутит цикл сообщений до выхода.
pub fn run() -> Result<()> {
    // Одна полоска на пользователя: второй экземпляр просто выходит.
    // SAFETY: имя статическое; дескриптор держится до конца функции, то есть всё время работы.
    let _single = unsafe { CreateMutexW(None, true, w!(r"Local\bills777.SingleInstance")) }
        .context("could not check whether bills777 is already running")?;
    // SAFETY: читает код ошибки последнего вызова — CreateMutexW выше.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(());
    }

    // Чёткость на любых масштабах: каждый монитор со своим. Ошибка значит, что режим уже задан
    // (например, ярлыком совместимости), — тогда остаётся он.
    // SAFETY: вызов до создания окон, как требует Windows.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let paths = Paths::locate()?;
    log::init(paths.root());
    install_panic_hook();

    let (settings, saved, first_run) = match saver::load(&paths.settings()) {
        Loaded::File(settings) => {
            let position = (settings.x, settings.y);
            (settings, Some(position), false)
        }
        Loaded::Missing => (Settings::default(), None, true),
        Loaded::Broken => (Settings::default(), None, false),
    };

    // SAFETY: модуль самой программы; классы и окна живут до выхода из процесса.
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }
        .context("could not get the program module")?
        .into();
    register_classes(instance)?;
    let window = create_strip_window(instance, settings.always_on_top)?;
    STRIP_WINDOW.set(window.0 as isize);
    // Углы скругляет и кромку рисует система (Windows 11); не умеет — кромку рисуем сами.
    let system_frame = dwm::round_corners(window);
    if system_frame && let Err(error) = dwm::set_border(window, Color::KEYLINE) {
        log::error("The window border colour was not set", error);
    }
    // SAFETY: строка статическая.
    TASKBAR_CREATED.set(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });

    // SAFETY: окно только что создано этим потоком.
    let scale = layout::scale_for_dpi(unsafe { GetDpiForWindow(window) });
    let painter = Painter::for_window(window, scale)?;
    let (sender, events) = channel();
    let poster = Poster::new(sender, window);
    let thresholds = settings.thresholds();
    let mut app = App {
        window,
        painter,
        system_frame,
        settings,
        thresholds,
        saved,
        origin: (0, 0),
        market: Market::default(),
        comex: None,
        yahoo_ok_ms: None,
        yahoo_failing: false,
        feed: FeedState::Connecting {
            after_failure: false,
        },
        view: None,
        hover: None,
        tracking: false,
        drag: None,
        hidden: false,
        fade: ColorFade::new(Color::PLATE_EDGE),
        fading: false,
        started: Instant::now(),
        render_failed: false,
        events,
        saver: Saver::start(paths.settings()),
        binance: BinanceFeed::start(poster.clone()),
        yahoo: YahooFeed::start(poster),
        stopped: false,
    };
    app.register_hotkey();
    app.place();
    if first_run {
        // Самый первый запуск: место у верха главного монитора — оно же в новом файле.
        app.remember_position();
    }
    app.refresh();
    // SAFETY: окно принадлежит этому потоку. Ответ — было ли окно видно до вызова, не ошибка.
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
    }
    APP.with(|cell| *cell.borrow_mut() = Some(app));

    autostart::repair();
    match Tray::create(instance) {
        Ok(tray) => TRAY.with(|cell| *cell.borrow_mut() = Some(tray)),
        Err(error) => log::error("The tray icon was not created", format!("{error:#}")),
    }

    message_loop();

    // Цикл кончился не через «Выход» (например, сеанс Windows закрывается) — всё равно
    // закрываем соединения и дописываем настройки.
    if let Some(mut app) = APP.with(|cell| cell.borrow_mut().take()) {
        app.stop_services();
    }
    TRAY.with(|cell| drop(cell.borrow_mut().take()));
    Ok(())
}

fn install_panic_hook() {
    // Полоска висит всегда: сбой в обработчике пишется в журнал, а работа продолжается.
    std::panic::set_hook(Box::new(|info| log::write(format!("Crash: {info}"))));
}

fn register_classes(instance: HINSTANCE) -> Result<()> {
    // SAFETY: системный курсор; структуры живут дольше вызовов, имена классов статические.
    unsafe {
        let arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let strip = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(strip_proc),
            hInstance: instance,
            hCursor: arrow,
            lpszClassName: STRIP_CLASS,
            ..Default::default()
        };
        let tray = WNDCLASSEXW {
            lpfnWndProc: Some(tray_proc),
            lpszClassName: tray::CLASS,
            ..strip
        };
        for class in [strip, tray] {
            if RegisterClassExW(&class) == 0 {
                bail!(
                    "could not register the window class: {}",
                    windows::core::Error::from_thread()
                );
            }
        }
    }
    Ok(())
}

/// Окно без рамки и заголовка. `WS_EX_TOOLWINDOW` убирает его из панели задач и Alt+Tab,
/// `WS_EX_NOACTIVATE` не даёт ему стать активным ни от щелчка, ни при показе. Видимым
/// его делает `run`, когда оно уже на месте и с кадром.
fn create_strip_window(instance: HINSTANCE, topmost: bool) -> Result<HWND> {
    let mut style: WINDOW_EX_STYLE = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    if topmost {
        style |= WS_EX_TOPMOST;
    }
    let (width, height) = layout::size_px(1.0);
    // SAFETY: класс зарегистрирован выше; строки статические.
    unsafe {
        CreateWindowExW(
            style,
            STRIP_CLASS,
            w!("bills777"),
            WS_POPUP,
            0,
            0,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .context("could not create the bills777 window")
}

fn message_loop() {
    let mut message = MSG::default();
    // SAFETY: обычный цикл сообщений потока; структура живёт дольше вызовов. TranslateMessage
    // сообщает лишь, был ли символ, — это не ошибка.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

// ---------- доступ к состоянию из обработчиков ----------

/// Работа над состоянием полоски. `None`, если состояние сейчас занято (сообщение пришло
/// изнутри другого обработчика) или уже уничтожено.
fn with_app<R>(work: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        guard.as_mut().map(work)
    })
}

/// Сбой в обработчике не должен ронять полоску: паника перехватывается (запись в журнал
/// делает хук), а сообщение уходит в обработку по умолчанию.
fn guarded<R>(work: impl FnOnce() -> R) -> Option<R> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

unsafe extern "system" fn strip_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_DESTROY => {
            // SAFETY: обычное завершение цикла сообщений.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        // Щелчок не делает полоску активной: фокус остаётся у терминала. Отвечаем здесь,
        // а не в `handle`: ответ нужен и когда состояние занято.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        _ => {}
    }
    match guarded(|| with_app(|app| app.handle(message, wparam, lparam)))
        .flatten()
        .flatten()
    {
        Some(result) => result,
        // SAFETY: параметры переданы системой без изменений.
        None => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

/// Скрытое окно значка в трее: щелчки по значку и «панель задач перезапустилась».
unsafe extern "system" fn tray_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_APP_TRAY {
        match (lparam.0 & 0xFFFF) as u32 {
            WM_LBUTTONUP => {
                guarded(|| with_app(App::show));
            }
            WM_RBUTTONUP => {
                guarded(|| tray_menu(window));
            }
            _ => {}
        }
        return LRESULT(0);
    }
    if message != 0 && message == TASKBAR_CREATED.get() {
        // Explorer перезапустился — значок нужно вернуть.
        guarded(|| TRAY.with(|cell| cell.borrow().as_ref().map(Tray::add)));
        return LRESULT(0);
    }
    // SAFETY: параметры переданы системой без изменений.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Меню значка. Пока оно открыто, крутится его собственный цикл сообщений, поэтому состояние
/// полоски на это время не занимается: она продолжает обновляться.
fn tray_menu(window: HWND) {
    let Some(topmost) = with_app(|app| app.settings.always_on_top) else {
        return;
    };
    let autostart_on = autostart::is_enabled();
    match tray::menu(window, topmost, autostart_on) {
        Some(Command::Topmost) => {
            with_app(|app| app.set_topmost(!topmost));
        }
        Some(Command::Autostart) => {
            if let Err(error) = autostart::set_enabled(!autostart_on) {
                log::error("Autostart was not switched", format!("{error:#}"));
            }
        }
        Some(Command::Exit) => {
            let strip = HWND(STRIP_WINDOW.get() as *mut _);
            // SAFETY: окно полоски живёт, пока крутится цикл сообщений.
            if let Err(error) =
                unsafe { PostMessageW(Some(strip), WM_APP_EXIT, WPARAM(0), LPARAM(0)) }
            {
                log::error("Exit from the tray menu did not reach the window", error);
            }
        }
        None => {}
    }
}

// ---------- состояние окна ----------

/// Полоску тянут мышью: где за неё взялись — от левого верхнего угла окна, пиксели.
#[derive(Clone, Copy, Debug)]
struct Drag {
    grab: (i32, i32),
    moved: bool,
}

struct App {
    window: HWND,
    painter: Painter,
    /// Углы и кромку рисует система (Windows 11).
    system_frame: bool,
    settings: Settings,
    thresholds: Thresholds,
    /// Место из файла или после перетаскивания: на него полоска возвращается при смене
    /// мониторов, если там её видно. `None` — места нет (файл с ошибкой): у верха главного.
    saved: Option<(i32, i32)>,
    /// Левый верхний угол окна сейчас, пиксели виртуального экрана.
    origin: (i32, i32),
    market: Market,
    comex: Option<Comex>,
    /// Когда Yahoo ответил в последний раз, мс UTC.
    yahoo_ok_ms: Option<i64>,
    /// Последняя попытка Yahoo не удалась.
    yahoo_failing: bool,
    feed: FeedState,
    /// Последний нарисованный вид; `None` — ещё ни одного.
    view: Option<View>,
    /// Слот ленты под курсором.
    hover: Option<usize>,
    /// Система сообщит, когда курсор уйдёт с окна.
    tracking: bool,
    drag: Option<Drag>,
    /// Спрятана сочетанием клавиш.
    hidden: bool,
    fade: ColorFade,
    /// Идут кадры смены фона.
    fading: bool,
    /// Начало отсчёта для анимации.
    started: Instant,
    /// Ошибка рисования уже в журнале: кадров много, запись одна.
    render_failed: bool,
    events: Receiver<AppEvent>,
    saver: Saver,
    binance: BinanceFeed,
    yahoo: YahooFeed,
    /// Соединения закрыты, настройки дописаны.
    stopped: bool,
}

impl App {
    /// Обработка сообщения окна. `None` — отдать обработке по умолчанию.
    fn handle(&mut self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            WM_APP_WAKE => {
                self.drain_events();
                Some(LRESULT(0))
            }
            WM_PAINT => {
                // SAFETY: окно принадлежит этому потоку; без проверки WM_PAINT шёл бы без конца.
                // Ответ — была ли область, не ошибка.
                unsafe {
                    let _ = ValidateRect(Some(self.window), None);
                }
                self.render();
                Some(LRESULT(0))
            }
            // Весь кадр рисует видеокарта: стирать фон незачем, он только мигнул бы.
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_TIMER => match wparam.0 {
                TIMER_TICK => {
                    self.kill_timer(TIMER_TICK);
                    self.refresh();
                    Some(LRESULT(0))
                }
                TIMER_FADE => {
                    self.fade_step();
                    Some(LRESULT(0))
                }
                _ => None,
            },
            WM_MOUSEMOVE => {
                self.mouse_move(lparam);
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                self.mouse_down(lparam);
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                self.mouse_up();
                Some(LRESULT(0))
            }
            // Мышь забрал кто-то другой — перетаскивание кончилось там, где оно было.
            WM_CAPTURECHANGED => {
                if lparam.0 != self.window.0 as isize {
                    self.end_drag();
                }
                None
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.set_hover(None);
                Some(LRESULT(0))
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                self.set_cursor();
                Some(LRESULT(1))
            }
            WM_HOTKEY if wparam.0 as i32 == HOTKEY_TOGGLE => {
                if self.hidden {
                    self.show();
                } else {
                    self.hide();
                }
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                if self.drag.is_some() {
                    // Полоску перетащили на монитор с другим масштабом.
                    self.follow_scale();
                } else {
                    // Масштаб экрана сменили в настройках — на сохранённое место.
                    self.place();
                }
                Some(LRESULT(0))
            }
            // Монитор отключили или поменяли разрешение — полоска не должна остаться за краем.
            WM_DISPLAYCHANGE => {
                self.place();
                None
            }
            WM_SETTINGCHANGE if wparam.0 as u32 == SPI_SETWORKAREA.0 => {
                self.place();
                None
            }
            WM_CLOSE | WM_APP_EXIT => {
                self.shutdown();
                Some(LRESULT(0))
            }
            // Windows завершает работу: настройки должны лечь на диск сейчас.
            WM_ENDSESSION if wparam.0 != 0 => {
                self.saver.finish();
                None
            }
            _ => None,
        }
    }

    // ---------- данные и вид ----------

    fn drain_events(&mut self) {
        let mut any = false;
        while let Ok(event) = self.events.try_recv() {
            any = true;
            match event {
                AppEvent::Feed(state) => self.feed = state,
                AppEvent::History(history) => self.market.load_history(*history),
                AppEvent::Stream { klines, mark } => {
                    for (interval, kline) in klines {
                        self.market.apply_kline(interval, kline);
                    }
                    if let Some((rate, next_funding_ms)) = mark {
                        self.market.apply_mark(rate, next_funding_ms);
                    }
                }
                AppEvent::OpenInterest { time_ms, value } => {
                    self.market.apply_oi_sample(time_ms, value);
                }
                AppEvent::OiPoints(points) => self.market.apply_oi_points(&points),
                AppEvent::PremiumNow(premium) => self.market.apply_premium_now(premium),
                AppEvent::PremiumKlines(interval, klines) => {
                    self.market.apply_premium_klines(interval, &klines);
                }
                AppEvent::Funding(payouts) => self.market.apply_funding(&payouts),
                AppEvent::Comex(comex) => {
                    self.comex = Some(*comex);
                    self.yahoo_ok_ms = Some(utc_now_ms());
                    self.yahoo_failing = false;
                }
                AppEvent::YahooFailed => self.yahoo_failing = true,
            }
        }
        // Будильник без событий: их уже забрал предыдущий.
        if any {
            self.refresh();
        }
    }

    /// Вид из данных; изменился — кадр. Фон вердикта меняется плавно.
    fn refresh(&mut self) {
        let now = utc_now_ms();
        let view = view::build(&Inputs {
            market: &self.market,
            comex: self.comex.as_ref(),
            yahoo_silent: self.yahoo_silent(now),
            feed: self.feed,
            thresholds: &self.thresholds,
            interval: self.settings.window,
            hover: self.hover,
            now_ms: now,
            clock: &clock::local_clock,
        });
        self.schedule_tick(now);
        if self.view.as_ref() == Some(&view) {
            return;
        }
        let background = render::verdict_background(view.verdict.tone);
        if self.view.is_none() || self.hidden {
            // Первый кадр и спрятанная полоска — без анимации: смотреть на неё некому.
            self.fade = ColorFade::new(background);
        } else {
            self.fade
                .start(background, self.elapsed_ms(), VERDICT_FADE_MS);
            if self.fade.is_running() {
                self.start_fade();
            }
        }
        self.view = Some(view);
        self.render();
    }

    fn yahoo_silent(&self, now_ms: i64) -> bool {
        self.yahoo_failing
            && self
                .yahoo_ok_ms
                .is_none_or(|ok| now_ms - ok >= YAHOO_SILENT_MS)
    }

    /// Нет связи — отсчёт «повтор через N с»: будильник на миг, когда сменится число.
    fn schedule_tick(&mut self, now_ms: i64) {
        let FeedState::Offline { retry_at_utc_ms } = self.feed else {
            self.kill_timer(TIMER_TICK);
            return;
        };
        let left = retry_at_utc_ms - now_ms;
        if left <= 0 {
            self.kill_timer(TIMER_TICK);
            return;
        }
        // Число меняется, когда до попытки остаётся ровно целое число секунд: через
        // (left − 1) mod 1000 + 1 мс. Ещё 1 мс сверху — чтобы будильник не опередил смену.
        let delay = (left - 1).rem_euclid(1000) + 2;
        // SAFETY: окно принадлежит этому потоку; тот же номер заменяет прежний будильник.
        if unsafe { SetTimer(Some(self.window), TIMER_TICK, delay as u32, None) } == 0 {
            log::write("The countdown timer was not set.");
        }
    }

    fn elapsed_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }

    fn start_fade(&mut self) {
        if self.fading {
            return;
        }
        // SAFETY: окно принадлежит этому потоку.
        if unsafe { SetTimer(Some(self.window), TIMER_FADE, FADE_FRAME_MS, None) } == 0 {
            // Без будильника анимации не будет: сразу конечный цвет.
            self.fade.update(f64::INFINITY);
            return;
        }
        self.fading = true;
    }

    fn fade_step(&mut self) {
        if !self.fade.update(self.elapsed_ms()) {
            self.kill_timer(TIMER_FADE);
            self.fading = false;
        }
        self.render();
    }

    fn kill_timer(&self, id: usize) {
        // SAFETY: окно принадлежит этому потоку. Ошибка значит, что будильника и не было.
        unsafe {
            let _ = KillTimer(Some(self.window), id);
        }
    }

    fn render(&mut self) {
        if self.hidden {
            return;
        }
        let Some(view) = &self.view else {
            return;
        };
        let background = self.fade.value();
        // Устройство потеряно — второй кадр рисуется уже на новом.
        for _ in 0..2 {
            if !self.painter.begin_frame(Color::INK) {
                return;
            }
            render::draw(&mut self.painter, view, background, !self.system_frame);
            match self.painter.end_frame() {
                Ok(Drawn::Done) => {
                    self.render_failed = false;
                    return;
                }
                Ok(Drawn::Lost) => {}
                Err(error) => {
                    if !self.render_failed {
                        self.render_failed = true;
                        log::error("The strip was not drawn", format!("{error:#}"));
                    }
                    return;
                }
            }
        }
    }

    // ---------- мышь ----------

    /// Точка сообщения мыши в пунктах от левого верхнего угла окна.
    fn point(&self, lparam: LPARAM) -> (f32, f32) {
        let scale = self.painter.scale();
        let x = f32::from(lparam.0 as u16 as i16);
        let y = f32::from((lparam.0 >> 16) as u16 as i16);
        (x / scale, y / scale)
    }

    fn slot_count(&self) -> usize {
        self.view.as_ref().map_or(0, |view| view.band.slots.len())
    }

    fn mouse_move(&mut self, lparam: LPARAM) {
        if !self.tracking {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.window,
                dwHoverTime: 0,
            };
            // SAFETY: структура живёт дольше вызова.
            self.tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
        }
        if let Some(drag) = self.drag {
            let Some(cursor) = cursor() else {
                return;
            };
            let to = (cursor.0 - drag.grab.0, cursor.1 - drag.grab.1);
            if to != self.origin {
                self.move_to(to);
                if let Some(drag) = &mut self.drag {
                    drag.moved = true;
                }
                // Перешли на монитор с другим масштабом — размер по нему.
                self.follow_scale();
            }
            return;
        }
        let (x, y) = self.point(lparam);
        let hover = match layout::hit(x, y, self.slot_count()) {
            Zone::Slot(index) => Some(index),
            Zone::Tab(_) | Zone::Drag => None,
        };
        self.set_hover(hover);
    }

    fn mouse_down(&mut self, lparam: LPARAM) {
        let (x, y) = self.point(lparam);
        if let Zone::Tab(interval) = layout::hit(x, y, self.slot_count()) {
            // Переключатель меняет окно всей полоски сразу; таскать за него нельзя.
            if interval != self.settings.window {
                self.settings.window = interval;
                self.hover = None;
                self.saver.save(&self.settings);
                self.refresh();
            }
            return;
        }
        let Some(cursor) = cursor() else {
            return;
        };
        // Место окна — у системы: его могли сдвинуть и без нас (смена мониторов).
        let mut rect = RECT::default();
        // SAFETY: окно принадлежит этому потоку; структура живёт дольше вызова.
        if unsafe { GetWindowRect(self.window, &mut rect) }.is_ok() {
            self.origin = (rect.left, rect.top);
        }
        self.drag = Some(Drag {
            grab: (cursor.0 - self.origin.0, cursor.1 - self.origin.1),
            moved: false,
        });
        // SAFETY: окно принадлежит этому потоку. Ответ — прежний владелец мыши, он не нужен.
        unsafe {
            SetCapture(self.window);
        }
    }

    fn mouse_up(&mut self) {
        // SAFETY: окно принадлежит этому потоку. Ошибка значит, что мышь уже не у нас.
        unsafe {
            let _ = ReleaseCapture();
        }
        self.end_drag();
    }

    fn end_drag(&mut self) {
        if let Some(drag) = self.drag.take()
            && drag.moved
        {
            self.remember_position();
        }
    }

    fn set_hover(&mut self, hover: Option<usize>) {
        if self.hover != hover {
            self.hover = hover;
            self.refresh();
        }
    }

    /// Курсор как в макете: рука над переключателем, перекрестие над лентой.
    fn set_cursor(&self) {
        let mut point = POINT::default();
        // SAFETY: указатель — на локальное значение; окно принадлежит этому потоку.
        let found = unsafe {
            GetCursorPos(&mut point).is_ok() && ScreenToClient(self.window, &mut point).as_bool()
        };
        if !found {
            return;
        }
        let scale = self.painter.scale();
        let (x, y) = (point.x as f32 / scale, point.y as f32 / scale);
        let shape = match layout::hit(x, y, self.slot_count()) {
            Zone::Tab(_) => IDC_HAND,
            _ if layout::BARS.contains(x, y) => IDC_CROSS,
            _ => IDC_ARROW,
        };
        // SAFETY: системный курсор, загружается из системы, а не из файла.
        unsafe {
            SetCursor(LoadCursorW(None, shape).ok());
        }
    }

    // ---------- окно ----------

    fn show(&mut self) {
        let was_hidden = std::mem::replace(&mut self.hidden, false);
        // SAFETY: окно принадлежит этому потоку. ShowWindow отвечает, было ли окно видно,
        // — не ошибка; не вышло поднять окно над другими — оно хотя бы видно.
        unsafe {
            let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
            if !self.settings.always_on_top {
                let _ = SetWindowPos(
                    self.window,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
        if was_hidden {
            // Пока была спрятана, кадры не рисовались.
            self.render();
        }
    }

    fn hide(&mut self) {
        self.end_drag();
        self.hidden = true;
        // SAFETY: окно принадлежит этому потоку. Ответ — было ли окно видно, не ошибка;
        // мыши у окна может уже не быть.
        unsafe {
            let _ = ReleaseCapture();
            let _ = ShowWindow(self.window, SW_HIDE);
        }
        self.tracking = false;
        self.set_hover(None);
    }

    fn set_topmost(&mut self, on: bool) {
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        // SAFETY: окно принадлежит этому потоку.
        let result = unsafe {
            SetWindowPos(
                self.window,
                Some(after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
        if let Err(error) = result {
            log::error("Always on top was not switched", error);
            return;
        }
        self.settings.always_on_top = on;
        self.saver.save(&self.settings);
    }

    fn register_hotkey(&self) {
        let hotkey = match self.settings.hotkey() {
            Ok(hotkey) => hotkey,
            Err(error) => {
                log::error("The hotkey is not set", format!("{error:#}"));
                return;
            }
        };
        let mut modifiers = MOD_NOREPEAT;
        for (on, flag) in [
            (hotkey.ctrl, MOD_CONTROL),
            (hotkey.alt, MOD_ALT),
            (hotkey.shift, MOD_SHIFT),
            (hotkey.win, MOD_WIN),
        ] {
            if on {
                modifiers |= flag;
            }
        }
        // SAFETY: окно принадлежит этому потоку.
        let registered =
            unsafe { RegisterHotKey(Some(self.window), HOTKEY_TOGGLE, modifiers, hotkey.key) };
        if let Err(error) = registered {
            log::write(format!(
                "{} is taken by another program, the strip works without it: {error}",
                self.settings.hotkey
            ));
        }
    }

    /// Ставит полоску: на сохранённое место, если там видно хотя бы 120 × 40 пунктов, иначе —
    /// к верху главного монитора по центру. Размер — по масштабу монитора, на котором она
    /// окажется (ТЗ, раздел 8).
    fn place(&mut self) {
        let monitors = monitors();
        let current = self.painter.scale();
        // Масштаб — монитора, на котором больше всего от полоски, поставленной в `position`.
        let scale_at = |position: (i32, i32)| {
            dpi_at(strip_bounds(position, current)).map_or(current, layout::scale_for_dpi)
        };
        let saved = self.saved.filter(|position| {
            placement::is_visible(strip_bounds(*position, scale_at(*position)), &monitors)
        });
        let position = match saved {
            Some(position) => position,
            None => match placement::home(&monitors, |scale| layout::size_px(scale).0) {
                Some(home) => home,
                // Мониторов нет (не бывает, пока работает рабочий стол) — остаёмся, где стоим.
                None => self.origin,
            },
        };
        let scale = scale_at(position);
        if let Err(error) = self.painter.set_scale(scale) {
            log::error("The frame did not change size", format!("{error:#}"));
        }
        let (width, height) = layout::size_px(scale);
        // SAFETY: окно принадлежит этому потоку.
        let placed = unsafe {
            SetWindowPos(
                self.window,
                None,
                position.0,
                position.1,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        match placed {
            Ok(()) => self.origin = position,
            Err(error) => log::error("The strip did not move into place", error),
        }
        // Система могла решить о масштабе иначе (окно на стыке мониторов) — размер по ней.
        self.follow_scale();
        self.render();
    }

    fn move_to(&mut self, position: (i32, i32)) {
        // SAFETY: окно принадлежит этому потоку.
        let moved = unsafe {
            SetWindowPos(
                self.window,
                None,
                position.0,
                position.1,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        match moved {
            Ok(()) => self.origin = position,
            Err(error) => log::error("The strip did not move", error),
        }
    }

    /// Масштаб окна у системы разошёлся с кадром: кадр и окно — под новый. Полоску тянут —
    /// точка, за которую взялись, остаётся под курсором.
    fn follow_scale(&mut self) {
        // SAFETY: окно принадлежит этому потоку.
        let scale = layout::scale_for_dpi(unsafe { GetDpiForWindow(self.window) });
        let old = self.painter.scale();
        if scale == old {
            return;
        }
        if let Err(error) = self.painter.set_scale(scale) {
            log::error("The frame did not change size", format!("{error:#}"));
        }
        let mut position = self.origin;
        if let Some(drag) = &mut self.drag {
            let ratio = scale / old;
            drag.grab = (
                (drag.grab.0 as f32 * ratio).round() as i32,
                (drag.grab.1 as f32 * ratio).round() as i32,
            );
            if let Some(cursor) = cursor() {
                position = (cursor.0 - drag.grab.0, cursor.1 - drag.grab.1);
            }
        }
        let (width, height) = layout::size_px(scale);
        // SAFETY: окно принадлежит этому потоку.
        let resized = unsafe {
            SetWindowPos(
                self.window,
                None,
                position.0,
                position.1,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        match resized {
            Ok(()) => self.origin = position,
            Err(error) => log::error("The strip did not change size", error),
        }
        self.render();
    }

    /// Место запоминается до следующего запуска.
    fn remember_position(&mut self) {
        self.saved = Some(self.origin);
        self.settings.x = self.origin.0;
        self.settings.y = self.origin.1;
        self.saver.save(&self.settings);
    }

    /// «Выход» из трея: соединения закрываются, настройки дописываются, окно уничтожается.
    fn shutdown(&mut self) {
        self.stop_services();
        // SAFETY: окно принадлежит этому потоку; WM_DESTROY завершит цикл сообщений.
        if let Err(error) = unsafe { DestroyWindow(self.window) } {
            log::error("The window was not closed", error);
            // SAFETY: обычное завершение цикла сообщений, раз окно не закрылось само.
            unsafe { PostQuitMessage(0) };
        }
    }

    fn stop_services(&mut self) {
        if std::mem::replace(&mut self.stopped, true) {
            return;
        }
        self.kill_timer(TIMER_TICK);
        self.kill_timer(TIMER_FADE);
        // SAFETY: окно принадлежит этому потоку. Ошибка значит, что сочетание и не было
        // зарегистрировано (занято другой программой).
        unsafe {
            let _ = UnregisterHotKey(Some(self.window), HOTKEY_TOGGLE);
        }
        self.binance.stop();
        self.yahoo.stop();
        self.saver.finish();
    }
}

// ---------- экран ----------

fn strip_bounds(position: (i32, i32), scale: f32) -> Bounds {
    let (width, height) = layout::size_px(scale);
    Bounds::new(
        position.0,
        position.1,
        position.0 + width,
        position.1 + height,
    )
}

fn bounds(rect: RECT) -> Bounds {
    Bounds::new(rect.left, rect.top, rect.right, rect.bottom)
}

/// Курсор в пикселях виртуального экрана.
fn cursor() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: указатель — на локальное значение.
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some((point.x, point.y))
}

fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _dc: HDC,
        _bounds: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `data` — указатель на вектор из `monitors`, живой на время перебора;
        // структуры — локальные, с заполненным размером.
        unsafe {
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
                // DPI не узнали — 0: масштаб как у экрана 100 %.
                let dpi = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
                    .map_or(0, |()| dpi_x);
                let scale = layout::scale_for_dpi(dpi);
                let list = &mut *(data.0 as *mut Vec<Monitor>);
                list.push(Monitor {
                    area: bounds(info.rcMonitor),
                    work: bounds(info.rcWork),
                    primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
                    scale,
                });
            }
        }
        true.into()
    }

    let mut list: Vec<Monitor> = Vec::new();
    // SAFETY: обратный вызов получает указатель на `list`, который живёт дольше перебора.
    // Не перебрались — список пуст, и полоска останется, где стоит.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut list as isize));
    }
    list
}

/// DPI монитора, на котором больше всего от прямоугольника.
fn dpi_at(rect: Bounds) -> Option<u32> {
    let bounds = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };
    let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
    // SAFETY: указатели — на локальные значения.
    unsafe {
        let monitor = MonitorFromRect(&bounds, MONITOR_DEFAULTTONEAREST);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).ok()?;
    }
    Some(dpi_x)
}
