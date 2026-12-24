//! `std::http`'s client error and status rules, one source shared by the compiled runtime (`http.rs`) and the interpreter
//! (`src/interpreter/builtins/std_http.rs`, which includes this file by `#[path]`). Each engine sends requests its own
//! way; what a failure is called, how it reads and when to ask again is decided only here.

/// Why a client request did not produce a response. A response with any status, 4xx and 5xx included, is
/// `Ok(Response)`: read `status_code()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// The request took longer than its timeout
    Timeout,
    /// The request was canceled before it finished
    Canceled,
    /// The connection could not be made (DNS, refused, unreachable); the text says why
    Connect(String),
    /// The server answered with a non-2xx status (from `Response::error_for_status`)
    Status(u16),
    /// Anything else (a malformed method, a body that broke off, a TLS failure); the text says why
    Other(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Timeout => write!(f, "timed out"),
            HttpError::Canceled => write!(f, "request canceled"),
            HttpError::Connect(why) => write!(f, "connection failed: {why}"),
            HttpError::Status(code) => write!(f, "HTTP status {code}"),
            HttpError::Other(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for HttpError {}

impl From<String> for HttpError {
    fn from(why: String) -> Self {
        HttpError::Other(why)
    }
}

impl From<&str> for HttpError {
    fn from(why: &str) -> Self {
        HttpError::Other(why.to_string())
    }
}

/// `HttpError::is_retryable`: a timeout, a failed connection, or a status that means busy or briefly away (too many
/// requests, bad gateway, unavailable, gateway timeout).
pub fn is_retryable(e: &HttpError) -> bool {
    match e {
        HttpError::Timeout | HttpError::Connect(_) => true,
        HttpError::Status(code) => matches!(code, 429 | 502 | 503 | 504),
        HttpError::Canceled | HttpError::Other(_) => false,
    }
}

/// True for a 2xx status.
pub fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// `Response::error_for_status`: `Err(HttpError::Status(code))` for every status that is not 2xx.
pub fn error_for_status(status: u16) -> Result<(), HttpError> {
    if is_success(status) {
        Ok(())
    } else {
        Err(HttpError::Status(status))
    }
}
