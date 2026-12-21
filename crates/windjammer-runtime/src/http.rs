//! HTTP client and server
//!
//! Windjammer's `std::http` module maps to these functions.

use axum::{
    extract::Request as AxumRequest,
    http::StatusCode,
    response::{IntoResponse, Response as AxumResponse},
    routing::{
        delete as axum_delete, get as axum_get, patch as axum_patch, post as axum_post,
        put as axum_put,
    },
    Router as AxumRouter,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use tokio::runtime::Runtime;

// ============================================================================
// HTTP METHOD
// ============================================================================

/// HTTP request method (GET, POST, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HttpMethod {
    GET,
    POST,
    PUT,
    DELETE,
    PATCH,
    HEAD,
    OPTIONS,
}

impl HttpMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            HttpMethod::GET => "GET",
            HttpMethod::POST => "POST",
            HttpMethod::PUT => "PUT",
            HttpMethod::DELETE => "DELETE",
            HttpMethod::PATCH => "PATCH",
            HttpMethod::HEAD => "HEAD",
            HttpMethod::OPTIONS => "OPTIONS",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "GET" => Some(HttpMethod::GET),
            "POST" => Some(HttpMethod::POST),
            "PUT" => Some(HttpMethod::PUT),
            "DELETE" => Some(HttpMethod::DELETE),
            "PATCH" => Some(HttpMethod::PATCH),
            "HEAD" => Some(HttpMethod::HEAD),
            "OPTIONS" => Some(HttpMethod::OPTIONS),
            _ => None,
        }
    }
}

impl std::fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialEq<str> for HttpMethod {
    fn eq(&self, other: &str) -> bool {
        self.as_str().eq_ignore_ascii_case(other)
    }
}

impl PartialEq<&str> for HttpMethod {
    fn eq(&self, other: &&str) -> bool {
        self.as_str().eq_ignore_ascii_case(other)
    }
}

impl From<&axum::http::Method> for HttpMethod {
    fn from(method: &axum::http::Method) -> Self {
        HttpMethod::from(method.clone())
    }
}

impl From<axum::http::Method> for HttpMethod {
    fn from(method: axum::http::Method) -> Self {
        match method {
            axum::http::Method::GET => HttpMethod::GET,
            axum::http::Method::POST => HttpMethod::POST,
            axum::http::Method::PUT => HttpMethod::PUT,
            axum::http::Method::DELETE => HttpMethod::DELETE,
            axum::http::Method::PATCH => HttpMethod::PATCH,
            axum::http::Method::HEAD => HttpMethod::HEAD,
            axum::http::Method::OPTIONS => HttpMethod::OPTIONS,
            _ => HttpMethod::GET, // fallback for extension methods
        }
    }
}

// ============================================================================
// CLIENT ERRORS
// ============================================================================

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

impl HttpError {
    /// True when asking again can succeed: a timeout, a failed connection, or a server that is busy or
    /// briefly away (status 429, 502, 503 or 504, the usual convention). A canceled request was stopped on
    /// purpose, and other statuses (404, 500, ...) answer the same way again, so they are not retried.
    pub fn is_retryable(&self) -> bool {
        match self {
            HttpError::Timeout | HttpError::Connect(_) => true,
            HttpError::Status(code) => matches!(code, 429 | 502 | 503 | 504),
            HttpError::Canceled | HttpError::Other(_) => false,
        }
    }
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

/// True when a hyper error in the source chain says the request was canceled. reqwest has no predicate for
/// this, but the chain holds the typed `hyper::Error`, so the answer comes from its type and never from the
/// error text (which also carries the request URL: `.../orders/canceled` is not a cancellation).
fn is_canceled(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = source {
        if err
            .downcast_ref::<hyper::Error>()
            .is_some_and(|h| h.is_canceled())
        {
            return true;
        }
        source = err.source();
    }
    false
}

impl From<reqwest::Error> for HttpError {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            return HttpError::Timeout;
        }
        if is_canceled(&e) {
            return HttpError::Canceled;
        }
        if e.is_connect() {
            return HttpError::Connect(e.to_string());
        }
        HttpError::Other(e.to_string())
    }
}

impl From<std::io::Error> for HttpError {
    fn from(e: std::io::Error) -> Self {
        HttpError::Other(e.to_string())
    }
}

// ============================================================================
// CLIENT TYPES
// ============================================================================

/// HTTP Response from client requests
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub headers: HashMap<String, String>,
}

impl Response {
    /// Get response body as string
    pub fn text(&self) -> Result<String, String> {
        String::from_utf8(self.body.clone()).map_err(|e| e.to_string())
    }

    /// Get response body as JSON
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_slice(&self.body).map_err(|e| e.to_string())
    }

    /// Get response body as bytes
    pub fn bytes(&self) -> Vec<u8> {
        self.body.clone()
    }

    /// `Ok(self)` for a 2xx status, `Err(HttpError::Status(code))` otherwise
    pub fn error_for_status(self) -> Result<Response, HttpError> {
        if self.is_success() {
            Ok(self)
        } else {
            Err(HttpError::Status(self.status))
        }
    }

    /// Get status code
    pub fn status_code(&self) -> u16 {
        self.status
    }

    /// Check if response is successful (2xx)
    pub fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    /// Get header value
    pub fn header(&self, key: &str) -> Option<String> {
        self.headers.get(key).cloned()
    }
}

// ============================================================================
// CLIENT FUNCTIONS
// ============================================================================

/// Perform a GET request
pub fn get(url: &str) -> Result<Response, HttpError> {
    crate::caps::net_connect(url);
    let rt = Runtime::new().map_err(HttpError::from)?;
    rt.block_on(async {
        let response = reqwest::get(url).await.map_err(HttpError::from)?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let body = response.bytes().await.map_err(HttpError::from)?.to_vec();

        Ok(Response {
            status,
            body,
            headers,
        })
    })
}

/// Perform a POST request with JSON body
pub fn post_json<T: serde::Serialize>(url: &str, body: &T) -> Result<Response, HttpError> {
    crate::caps::net_connect(url);
    let rt = Runtime::new().map_err(HttpError::from)?;
    rt.block_on(async {
        let client = reqwest::Client::new();
        let response = client
            .post(url)
            .json(body)
            .send()
            .await
            .map_err(HttpError::from)?;

        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let body = response.bytes().await.map_err(HttpError::from)?.to_vec();

        Ok(Response {
            status,
            body,
            headers,
        })
    })
}

/// Perform a POST request with string body
pub fn post(url: &str, body: &str) -> Result<Response, HttpError> {
    crate::caps::net_connect(url);
    client_send_with_body(reqwest::Method::POST, url, Some(body))
}

/// Perform a PUT request with string body
pub fn put(url: &str, body: &str) -> Result<Response, HttpError> {
    crate::caps::net_connect(url);
    client_send_with_body(reqwest::Method::PUT, url, Some(body))
}

/// Perform a PATCH request with string body
pub fn patch(url: &str, body: &str) -> Result<Response, HttpError> {
    crate::caps::net_connect(url);
    client_send_with_body(reqwest::Method::PATCH, url, Some(body))
}

/// Perform a DELETE request
pub fn delete(url: &str) -> Result<Response, HttpError> {
    crate::caps::net_connect(url);
    client_send_with_body(reqwest::Method::DELETE, url, None)
}

/// Perform a HEAD request
pub fn head(url: &str) -> Result<Response, HttpError> {
    crate::caps::net_connect(url);
    client_send_with_body(reqwest::Method::HEAD, url, None)
}

fn client_send_with_body(
    method: reqwest::Method,
    url: &str,
    body: Option<&str>,
) -> Result<Response, HttpError> {
    let rt = Runtime::new().map_err(HttpError::from)?;
    rt.block_on(async {
        let client = reqwest::Client::new();
        let mut builder = client.request(method, url);
        if let Some(body) = body {
            builder = builder.body(body.to_string());
        }
        let response = builder.send().await.map_err(HttpError::from)?;

        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let body = response.bytes().await.map_err(HttpError::from)?.to_vec();

        Ok(Response {
            status,
            body,
            headers,
        })
    })
}

/// A client request under construction: `http::request(method, url)`, then `header` / `body` /
/// `timeout_secs`, then `send`.
#[derive(Debug, Clone)]
pub struct ClientRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    timeout_secs: Option<u64>,
}

/// Start a request. The capability check runs here (the url is what the program is allowed to
/// reach) and again at `send`.
pub fn request(method: impl AsRef<str>, url: impl AsRef<str>) -> ClientRequest {
    crate::caps::net_connect(url.as_ref());
    ClientRequest {
        method: method.as_ref().to_ascii_uppercase(),
        url: url.as_ref().to_string(),
        headers: Vec::new(),
        body: None,
        timeout_secs: None,
    }
}

impl ClientRequest {
    /// Add a request header.
    pub fn header(mut self, key: impl AsRef<str>, value: impl AsRef<str>) -> Self {
        self.headers.push((key.as_ref().to_string(), value.as_ref().to_string()));
        self
    }

    /// Set the request body.
    pub fn body(mut self, body: impl AsRef<str>) -> Self {
        self.body = Some(body.as_ref().to_string());
        self
    }

    /// Give up after this many seconds (connect and response together).
    pub fn timeout_secs(mut self, secs: i64) -> Self {
        self.timeout_secs = Some(secs.max(0) as u64);
        self
    }

    /// Send the request.
    pub fn send(self) -> Result<Response, HttpError> {
        crate::caps::net_connect(&self.url);
        let method = reqwest::Method::from_bytes(self.method.as_bytes())
            .map_err(|e| HttpError::Other(e.to_string()))?;
        let rt = Runtime::new().map_err(HttpError::from)?;
        rt.block_on(async {
            let mut client = reqwest::Client::builder();
            if let Some(t) = self.timeout_secs {
                client = client.timeout(std::time::Duration::from_secs(t));
            }
            let client = client.build().map_err(HttpError::from)?;
            let mut builder = client.request(method, &self.url);
            for (k, v) in &self.headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
            if let Some(body) = &self.body {
                builder = builder.body(body.clone());
            }
            let response = builder.send().await.map_err(HttpError::from)?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();
            let body = response.bytes().await.map_err(HttpError::from)?.to_vec();
            Ok(Response { status, body, headers })
        })
    }
}

// ============================================================================
// SERVER TYPES
// ============================================================================

/// HTTP Request received by server
#[derive(Debug, Clone)]
pub struct Request {
    pub method: HttpMethod,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    /// Get request method
    pub fn method(&self) -> HttpMethod {
        self.method
    }

    /// Get request path
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Get query parameter
    pub fn query_param(&self, key: &str) -> Option<String> {
        self.query.get(key).cloned()
    }

    /// Get header value
    pub fn header(&self, key: &str) -> Option<String> {
        self.headers.get(key).cloned()
    }

    /// Get body as string
    pub fn body_string(&self) -> Result<String, String> {
        String::from_utf8(self.body.clone()).map_err(|e| e.to_string())
    }

    /// Get body as JSON
    pub fn body_json<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_slice(&self.body).map_err(|e| e.to_string())
    }
}

/// HTTP Response sent by server
#[derive(Debug, Clone)]
pub struct ServerResponse {
    pub status: u16,
    pub body: String,
    pub headers: HashMap<String, String>,
    pub binary_body: Option<Vec<u8>>,
}

impl ServerResponse {
    /// Create a response with explicit status and body.
    /// Status is Windjammer `int` (i64) — bare literals like `404` work without suffixes.
    pub fn new(status: i64, body: impl Into<String>) -> Self {
        Self {
            status: status as u16,
            body: body.into(),
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create a 200 OK response
    pub fn ok(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create a JSON response from a pre-serialized body
    pub fn json(body: impl Into<String>) -> Self {
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        Self {
            status: 200,
            body: body.into(),
            headers,
            binary_body: None,
        }
    }

    /// Create a JSON response from a serializable value
    pub fn json_value<T: serde::Serialize>(data: &T) -> Result<Self, String> {
        let body = serde_json::to_string(data).map_err(|e| e.to_string())?;
        Ok(Self::json(body))
    }

    /// Create a 201 Created response
    pub fn created(body: String) -> Self {
        Self {
            status: 201,
            body,
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create a 204 No Content response
    pub fn no_content() -> Self {
        Self {
            status: 204,
            body: String::new(),
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create a 400 Bad Request response
    pub fn bad_request(body: String) -> Self {
        Self {
            status: 400,
            body,
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create a 401 Unauthorized response
    pub fn unauthorized(body: String) -> Self {
        Self {
            status: 401,
            body,
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create a 403 Forbidden response
    pub fn forbidden(body: String) -> Self {
        Self {
            status: 403,
            body,
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create a 404 Not Found response
    pub fn not_found() -> Self {
        Self {
            status: 404,
            body: "Not Found".to_string(),
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create an error response with explicit status (Windjammer `int` / i64).
    pub fn error(status: i64, message: impl Into<String>) -> Self {
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "text/plain".to_string());
        Self {
            status: status as u16,
            body: message.into(),
            headers,
            binary_body: None,
        }
    }

    /// Create a binary response (WASM, images, etc.)
    pub fn binary(status: i64, data: Vec<u8>) -> Self {
        Self {
            status: status as u16,
            body: String::new(),
            headers: HashMap::new(),
            binary_body: Some(data),
        }
    }

    /// Create an HTML response
    pub fn html(body: String) -> Self {
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "text/html".to_string());
        Self {
            status: 200,
            body,
            headers,
            binary_body: None,
        }
    }

    /// Create a 500 Internal Server Error response
    pub fn internal_error(body: String) -> Self {
        Self {
            status: 500,
            body,
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Create a response with custom status
    pub fn with_status(status: u16, body: String) -> Self {
        Self {
            status,
            body,
            headers: HashMap::new(),
            binary_body: None,
        }
    }

    /// Add a header to the response (builder-style)
    pub fn header(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(key.into(), value.into());
        self
    }

    /// Add a header to the response (alias)
    pub fn with_header(mut self, key: String, value: String) -> Self {
        self.headers.insert(key, value);
        self
    }
}

impl IntoResponse for ServerResponse {
    fn into_response(self) -> AxumResponse {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);

        let mut response = if let Some(binary) = self.binary_body {
            (status, binary).into_response()
        } else {
            (status, self.body).into_response()
        };

        for (key, value) in self.headers {
            if let Ok(header_name) = axum::http::HeaderName::from_bytes(key.as_bytes()) {
                if let Ok(header_value) = axum::http::HeaderValue::from_str(&value) {
                    response.headers_mut().insert(header_name, header_value);
                }
            }
        }

        response
    }
}

/// HTTP Router for building server routes
pub struct Router {
    inner: AxumRouter,
}

/// Run a user handler on the blocking pool. Handlers are synchronous Windjammer code and may call
/// `std::db` (which drives its own runtime with `block_on`), so they must not run on a tokio worker
/// thread. A panicking handler becomes a 500 response.
async fn run_handler_blocking<F>(f: F) -> ServerResponse
where
    F: FnOnce() -> ServerResponse + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(response) => response,
        Err(_) => ServerResponse::internal_error("handler panicked".to_string()),
    }
}

/// A route as axum 0.8 spells it: the `:name` and `*name` segments Windjammer programs write (the interpreter's
/// router reads them too) become `{name}` and `{*name}`; axum 0.8 panics on the old spelling.
fn axum_path(path: &str) -> String {
    path.split('/')
        .map(|seg| match (seg.strip_prefix(':'), seg.strip_prefix('*')) {
            (Some(n), _) => format!("{{{n}}}"),
            (_, Some(n)) => format!("{{*{n}}}"),
            _ => seg.to_string(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

impl Router {
    /// Create a new router
    pub fn new() -> Self {
        Self {
            inner: AxumRouter::new(),
        }
    }

    /// Add a GET route
    pub fn get<F>(self, path: &str, handler: F) -> Self
    where
        F: Fn(Request) -> ServerResponse + Clone + Send + Sync + 'static,
    {
        let path = axum_path(path);
        Self {
            inner: self.inner.route(
                &path,
                axum_get(move |req: AxumRequest| {
                    let handler = handler.clone();
                    async move {
                        let request = extract_request(req).await;
                        run_handler_blocking(move || handler(request)).await
                    }
                }),
            ),
        }
    }

    /// Add a POST route
    pub fn post<F>(self, path: &str, handler: F) -> Self
    where
        F: Fn(Request) -> ServerResponse + Clone + Send + Sync + 'static,
    {
        let path = axum_path(path);
        Self {
            inner: self.inner.route(
                &path,
                axum_post(move |req: AxumRequest| {
                    let handler = handler.clone();
                    async move {
                        let request = extract_request(req).await;
                        run_handler_blocking(move || handler(request)).await
                    }
                }),
            ),
        }
    }

    /// Add a PUT route
    pub fn put<F>(self, path: &str, handler: F) -> Self
    where
        F: Fn(Request) -> ServerResponse + Clone + Send + Sync + 'static,
    {
        let path = axum_path(path);
        Self {
            inner: self.inner.route(
                &path,
                axum_put(move |req: AxumRequest| {
                    let handler = handler.clone();
                    async move {
                        let request = extract_request(req).await;
                        run_handler_blocking(move || handler(request)).await
                    }
                }),
            ),
        }
    }

    /// Add a DELETE route
    pub fn delete<F>(self, path: &str, handler: F) -> Self
    where
        F: Fn(Request) -> ServerResponse + Clone + Send + Sync + 'static,
    {
        let path = axum_path(path);
        Self {
            inner: self.inner.route(
                &path,
                axum_delete(move |req: AxumRequest| {
                    let handler = handler.clone();
                    async move {
                        let request = extract_request(req).await;
                        run_handler_blocking(move || handler(request)).await
                    }
                }),
            ),
        }
    }

    /// Add a PATCH route
    pub fn patch<F>(self, path: &str, handler: F) -> Self
    where
        F: Fn(Request) -> ServerResponse + Clone + Send + Sync + 'static,
    {
        let path = axum_path(path);
        Self {
            inner: self.inner.route(
                &path,
                axum_patch(move |req: AxumRequest| {
                    let handler = handler.clone();
                    async move {
                        let request = extract_request(req).await;
                        run_handler_blocking(move || handler(request)).await
                    }
                }),
            ),
        }
    }
}

impl Default for Router {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse `application/x-www-form-urlencoded` query strings (e.g. URI query component).
pub fn parse_query_string(query: Option<&str>) -> HashMap<String, String> {
    query
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// Extract our Request type from Axum's request
async fn extract_request(req: AxumRequest) -> Request {
    let method = HttpMethod::from(req.method().clone());
    let path = req.uri().path().to_string();

    // Extract query parameters
    let query = parse_query_string(req.uri().query());

    // Extract headers
    let headers: HashMap<String, String> = req
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();

    // Extract body
    let body = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap_or_default()
        .to_vec();

    Request {
        method,
        path,
        query,
        headers,
        body,
    }
}

/// Start an HTTP server
pub fn serve(addr: &str, router: Router) -> Result<(), String> {
    crate::caps::net_listen(addr);
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let addr: SocketAddr = addr
            .parse()
            .map_err(|e: std::net::AddrParseError| e.to_string())?;
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| e.to_string())?;

        axum::serve(listener, router.inner)
            .await
            .map_err(|e| e.to_string())
    })
}

/// Start a simple HTTP server with a single handler function
pub fn serve_fn<F>(addr: &str, handler: F) -> Result<(), String>
where
    F: Fn(&Request) -> ServerResponse + Clone + Send + Sync + 'static,
{
    crate::caps::net_listen(addr);
    // axum 0.8 spells a catch-all `{*path}` (it panics on `/*path`), and the catch-all needs a non-empty tail: `/` is
    // its own route, so the handler sees every path (a file server's index)
    let root = handler.clone();
    let router = Router::new().get("/", move |req: Request| root(&req)).get("/{*path}", move |req: Request| handler(&req));
    serve(addr, router)
}

// ============================================================================
// SIMPLE SERVER API (Server::new + ServerRequest)
// ============================================================================

/// HTTP Server Request (received by simple server handlers)
#[derive(Debug, Clone)]
pub struct ServerRequest {
    pub method: HttpMethod,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl ServerRequest {
    /// Lookup a single query parameter by key.
    pub fn query_param(&self, key: &str) -> Option<String> {
        self.query.get(key).cloned()
    }

    /// Windjammer std name for query parameter lookup.
    pub fn query(&self, key: &str) -> Option<String> {
        self.query_param(key)
    }

    /// Case-insensitive header lookup.
    pub fn header(&self, key: &str) -> Option<String> {
        self.headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.clone())
    }
}

/// Simple HTTP server bound to address + port
#[derive(Debug, Clone)]
pub struct Server {
    pub address: String,
    pub port: i64,
}

impl Server {
    pub fn new(address: impl Into<String>, port: i64) -> Self {
        Self {
            address: address.into(),
            port,
        }
    }

    pub fn serve<F>(self, handler: F) -> Result<(), String>
    where
        F: Fn(ServerRequest) -> ServerResponse + Send + Sync + 'static,
    {
        server_serve(self.address, self.port, handler)
    }
}

/// Start a simple HTTP server with a catch-all handler
pub fn server_serve<F>(address: String, port: i64, handler: F) -> Result<(), String>
where
    F: Fn(ServerRequest) -> ServerResponse + Send + Sync + 'static,
{
    crate::caps::net_listen(&format!("{address}:{port}"));
    use std::sync::Arc;

    let handler = Arc::new(handler);
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let handler = handler.clone();
        let app = AxumRouter::new().fallback(move |req: AxumRequest| {
            let handler = handler.clone();
            async move {
                let method = HttpMethod::from(req.method().clone());
                let path = req.uri().path().to_string();
                let query = parse_query_string(req.uri().query());
                let headers: Vec<(String, String)> = req
                    .headers()
                    .iter()
                    .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.to_string(), s.to_string())))
                    .collect();
                let body_bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap_or_default();
                let body = String::from_utf8_lossy(&body_bytes).to_string();
                let wj_req = ServerRequest {
                    method,
                    path,
                    query,
                    headers,
                    body,
                };
                let response = run_handler_blocking(move || handler(wj_req)).await;
                response.into_response()
            }
        });

        let addr = format!("{}:{}", address, port);
        let socket_addr: SocketAddr = addr
            .parse()
            .map_err(|e: std::net::AddrParseError| e.to_string())?;
        let listener = tokio::net::TcpListener::bind(socket_addr)
            .await
            .map_err(|e| e.to_string())?;
        axum::serve(listener, app).await.map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connect_error_whose_url_says_canceled_is_still_a_connect_error() {
        // Port 1 on loopback refuses at once; the URL path carries the word the old text search matched.
        let err = reqwest::blocking::get("http://127.0.0.1:1/orders/canceled").unwrap_err();
        assert!(
            err.to_string().contains("canceled"),
            "the error text must carry the URL: {err}"
        );
        assert!(!is_canceled(&err));
        assert!(matches!(HttpError::from(err), HttpError::Connect(_)));
    }

    #[test]
    fn error_text_alone_never_means_canceled() {
        let plain = std::io::Error::other("operation was canceled");
        assert!(!is_canceled(&plain));
    }

    #[test]
    fn retryable_errors_are_timeouts_connects_and_busy_server_statuses() {
        assert!(HttpError::Timeout.is_retryable());
        assert!(HttpError::Connect("refused".into()).is_retryable());
        for code in [429, 502, 503, 504] {
            assert!(HttpError::Status(code).is_retryable(), "{code}");
        }
        for code in [400, 401, 404, 500, 501] {
            assert!(!HttpError::Status(code).is_retryable(), "{code}");
        }
        assert!(!HttpError::Canceled.is_retryable());
        assert!(!HttpError::Other("bad".into()).is_retryable());
    }

    #[test]
    fn error_for_status_passes_2xx_and_names_every_other_status() {
        let reply = |status| Response {
            status,
            body: Vec::new(),
            headers: HashMap::new(),
        };
        assert!(reply(200).error_for_status().is_ok());
        assert!(reply(204).error_for_status().is_ok());
        assert!(matches!(
            reply(404).error_for_status(),
            Err(HttpError::Status(404))
        ));
        assert!(matches!(
            reply(503).error_for_status(),
            Err(HttpError::Status(503))
        ));
    }

    #[test]
    fn http_error_text_is_the_contract_both_engines_share() {
        assert_eq!(HttpError::Timeout.to_string(), "timed out");
        assert_eq!(HttpError::Canceled.to_string(), "request canceled");
        assert_eq!(
            HttpError::Connect("refused".into()).to_string(),
            "connection failed: refused"
        );
        assert_eq!(HttpError::Status(404).to_string(), "HTTP status 404");
        assert_eq!(HttpError::Other("boom".into()).to_string(), "boom");
    }

    #[test]
    fn http_method_from_str_is_case_insensitive() {
        assert_eq!(HttpMethod::from_str_name("get"), Some(HttpMethod::GET));
        assert_eq!(HttpMethod::from_str_name("Post"), Some(HttpMethod::POST));
        assert_eq!(HttpMethod::from_str_name("UNKNOWN"), None);
    }

    #[test]
    fn http_method_partial_eq_str() {
        assert_eq!(HttpMethod::GET, "get");
        assert_eq!(HttpMethod::POST, "POST");
        assert_ne!(HttpMethod::DELETE, "GET");
    }

    #[test]
    fn http_method_display() {
        assert_eq!(HttpMethod::PATCH.to_string(), "PATCH");
    }

    #[test]
    fn test_response_constructors() {
        let resp = ServerResponse::ok("Hello".to_string());
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "Hello");

        let resp = ServerResponse::not_found();
        assert_eq!(resp.status, 404);

        let resp = ServerResponse::with_status(418, "I'm a teapot".to_string());
        assert_eq!(resp.status, 418);
    }

    #[test]
    fn test_response_with_header() {
        let resp = ServerResponse::ok("test".to_string())
            .with_header("X-Custom".to_string(), "value".to_string());

        assert_eq!(resp.headers.get("X-Custom"), Some(&"value".to_string()));
    }

    #[test]
    fn parse_query_string_extracts_params() {
        let q = parse_query_string(Some("as_of=2026-06-01&fmt=json"));
        assert_eq!(q.get("as_of"), Some(&"2026-06-01".to_string()));
        assert_eq!(q.get("fmt"), Some(&"json".to_string()));
    }

    #[test]
    fn server_request_query_param_lookup() {
        let mut query = HashMap::new();
        query.insert("as_of".to_string(), "2026-06-15".to_string());
        let req = ServerRequest {
            method: HttpMethod::GET,
            path: "/api/v1/reports/trial-balance".to_string(),
            query,
            headers: vec![],
            body: String::new(),
        };
        assert_eq!(req.query_param("as_of"), Some("2026-06-15".to_string()));
        assert_eq!(req.query_param("missing"), None);
    }

    #[test]
    fn server_request_header_lookup_is_case_insensitive() {
        let req = ServerRequest {
            method: HttpMethod::GET,
            path: "/api/v1/accounts".to_string(),
            query: HashMap::new(),
            headers: vec![("x-tenant-slug".to_string(), "demo".to_string())],
            body: String::new(),
        };
        assert_eq!(req.header("X-Tenant-Slug"), Some("demo".to_string()));
        assert_eq!(req.header("x-tenant-slug"), Some("demo".to_string()));
    }

    #[test]
    fn test_server_request_response() {
        let resp = ServerResponse::json("{\"ok\":true}".to_string());
        assert_eq!(resp.status, 200);
        assert_eq!(
            resp.headers.get("Content-Type"),
            Some(&"application/json".to_string())
        );

        let err = ServerResponse::error(404, "missing".to_string());
        assert_eq!(err.status, 404);

        let bin = ServerResponse::binary(200, vec![0x00, 0x01]);
        assert!(bin.binary_body.is_some());
    }
}
