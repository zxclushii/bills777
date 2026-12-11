//! HTTPS через системный WinHTTP — winhttp.dll, без сторонних библиотек: сессии, GET
//! с таймаутами и разжатием ответа. WebSocket Binance — в `binance.rs`, на тех же дескрипторах.

use std::ffi::c_void;
use std::fmt;

use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
    WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_DECOMPRESSION, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::{HSTRING, PCWSTR, w};

/// Сколько ждать DNS, соединения, отправки и каждой порции ответа, мс.
pub const TIMEOUT_MS: i32 = 10_000;
/// Ответ длиннее — что-то не то (самый большой, Yahoo за 10 дней, весит сотни КБ).
const MAX_BODY: usize = 8 << 20;

/// Чем кончился запрос, если не ответом 200.
#[derive(Debug)]
pub enum NetError {
    /// Ошибка WinHTTP на этом шаге.
    WinHttp { stage: &'static str, code: u32 },
    /// Сервер ответил этим статусом.
    Status(u32),
    /// Ответ длиннее разумного.
    TooLong,
}

impl NetError {
    /// Статус ответа сервера, если дело в нём.
    pub fn status(&self) -> Option<u32> {
        match self {
            Self::Status(code) => Some(*code),
            _ => None,
        }
    }
}

impl std::error::Error for NetError {}

impl fmt::Display for NetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WinHttp { stage, code } => write!(formatter, "{stage}: WinHTTP error {code}"),
            Self::Status(code) => write!(formatter, "HTTP {code}"),
            Self::TooLong => write!(formatter, "the response is longer than {MAX_BODY} bytes"),
        }
    }
}

/// Дескриптор WinHTTP, который закрывается сам.
pub struct Handle(pub *mut c_void);

impl Handle {
    /// Дескриптор из результата вызова; ноль — ошибка, её код берётся у системы.
    pub fn new(raw: *mut c_void, stage: &'static str) -> Result<Self, NetError> {
        if raw.is_null() {
            // SAFETY: читает код ошибки последнего вызова WinHTTP в этом потоке.
            let code = unsafe { GetLastError() }.0;
            Err(NetError::WinHttp { stage, code })
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: дескриптор открыт этим потоком и закрывается один раз. Ошибка закрытия
        // означает, что дескриптор уже недействителен, — делать с ним больше нечего.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// Код ошибки WinHTTP из `windows::core::Error` (HRESULT вида 0x8007xxxx).
pub fn win32_code(error: &windows::core::Error) -> u32 {
    (error.code().0 as u32) & 0xFFFF
}

/// Ошибка шага `stage` из ошибки вызова WinHTTP.
pub fn failed(stage: &'static str) -> impl Fn(windows::core::Error) -> NetError {
    move |error| NetError::WinHttp {
        stage,
        code: win32_code(&error),
    }
}

/// Сессия WinHTTP со сроками `TIMEOUT_MS`. `agent` — заголовок User-Agent.
pub fn open_session(agent: &str) -> Result<Handle, NetError> {
    let agent = HSTRING::from(agent);
    let open = |access: WINHTTP_ACCESS_TYPE| {
        // SAFETY: строка живёт дольше вызова; прокси и исключения не заданы.
        unsafe { WinHttpOpen(&agent, access, PCWSTR::null(), PCWSTR::null(), 0) }
    };
    // Прокси — как в системе, с автонастройкой (Windows 8.1+). Если и это не вышло —
    // прокси из настроек WinHTTP.
    let session = Handle::new(open(WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY), "session")
        .or_else(|_| Handle::new(open(WINHTTP_ACCESS_TYPE_DEFAULT_PROXY), "session"))?;
    // SAFETY: дескриптор сессии открыт строкой выше.
    unsafe {
        WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS)
            .map_err(failed("timeouts"))?;
    }
    Ok(session)
}

/// Соединение с одним хостом по HTTPS. WinHTTP сам держит и переиспользует TCP-соединения
/// сессии, так что запросы подряд не платят за рукопожатие TLS каждый раз.
pub struct Client {
    // Поля закрываются в порядке объявления: соединение, затем сессия.
    connect: Handle,
    _session: Handle,
}

impl Client {
    pub fn new(agent: &str, host: &str) -> Result<Self, NetError> {
        let session = open_session(agent)?;
        // SAFETY: сессия открыта; строка хоста живёт дольше вызова.
        let connect = Handle::new(
            unsafe {
                WinHttpConnect(
                    session.0,
                    &HSTRING::from(host),
                    INTERNET_DEFAULT_HTTPS_PORT,
                    0,
                )
            },
            "connection",
        )?;
        Ok(Self {
            connect,
            _session: session,
        })
    }

    /// GET `path` (с параметрами); тело ответа 200 текстом.
    pub fn get(&self, path: &str) -> Result<String, NetError> {
        // SAFETY: дескриптор запроса открыт здесь же и закрывается в конце функции; строки
        // и буферы живут дольше вызовов, длины буферов переданы.
        unsafe {
            let request = Handle::new(
                WinHttpOpenRequest(
                    self.connect.0,
                    w!("GET"),
                    &HSTRING::from(path),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                ),
                "request",
            )?;
            // Куки не нужны; не отключились — ни Binance, ни Yahoo без них не откажут.
            let _ = WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&WINHTTP_DISABLE_COOKIES.to_ne_bytes()),
            );
            // Сжатый ответ (Windows 8.1+) в разы меньше; не задалось — придёт несжатый.
            let _ = WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_DECOMPRESSION,
                Some(
                    &(WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE)
                        .to_ne_bytes(),
                ),
            );
            WinHttpSendRequest(request.0, None, None, 0, 0, 0)
                .map_err(failed("sending the request"))?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(failed("response"))?;
            let status = status_code(&request)?;
            if status != 200 {
                return Err(NetError::Status(status));
            }
            let mut body: Vec<u8> = Vec::new();
            loop {
                let mut available = 0u32;
                WinHttpQueryDataAvailable(request.0, &mut available)
                    .map_err(failed("reading the response"))?;
                if available == 0 {
                    break;
                }
                let start = body.len();
                if start + available as usize > MAX_BODY {
                    return Err(NetError::TooLong);
                }
                body.resize(start + available as usize, 0);
                let mut read = 0u32;
                WinHttpReadData(
                    request.0,
                    body[start..].as_mut_ptr().cast(),
                    available,
                    &mut read,
                )
                .map_err(failed("reading the response"))?;
                body.truncate(start + read as usize);
                if read == 0 {
                    break;
                }
            }
            Ok(String::from_utf8_lossy(&body).into_owned())
        }
    }
}

/// Статус ответа на запрос.
pub fn status_code(request: &Handle) -> Result<u32, NetError> {
    let mut status: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: запрос открыт и получил ответ; буфер — локальное число, его размер передан.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
    }
    .map_err(failed("response status"))?;
    Ok(status)
}
