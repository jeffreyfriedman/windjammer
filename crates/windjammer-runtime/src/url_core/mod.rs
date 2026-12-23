//! `std::url` parse and format, one source shared by the compiled runtime (`url.rs`) and the interpreter
//! (`src/interpreter/builtins/std_data.rs`, which includes this file by `#[path]`).

/// Parsed URL parts. Field names match `std::url.Url` / ecosystem helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    /// The explicit port (`:8080`); `None` when the text gave none or the scheme's own default
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

fn from_parsed(parsed: ::url::Url) -> Url {
    Url {
        scheme: parsed.scheme().to_string(),
        host: parsed.host_str().unwrap_or("").to_string(),
        port: parsed.port(),
        path: parsed.path().to_string(),
        query: parsed.query().map(str::to_string),
        fragment: parsed.fragment().map(str::to_string),
    }
}

/// Parse an absolute or relative-with-base URL string.
pub fn parse(text: &str) -> Result<Url, String> {
    let parsed = ::url::Url::parse(text).map_err(|e| e.to_string())?;
    Ok(from_parsed(parsed))
}

/// Reconstruct a URL string from parsed parts.
pub fn format(u: &Url) -> String {
    let mut out = String::new();
    if !u.scheme.is_empty() {
        out.push_str(&u.scheme);
        out.push_str("://");
    }
    out.push_str(&u.host);
    if let Some(port) = u.port {
        out.push(':');
        out.push_str(&port.to_string());
    }
    if u.path.is_empty() && !u.host.is_empty() {
        out.push('/');
    } else {
        out.push_str(&u.path);
    }
    if let Some(q) = &u.query {
        out.push('?');
        out.push_str(q);
    }
    if let Some(f) = &u.fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}
