//! URL parse / format / join — Windjammer `std::url`.
//!
//! Boundary signatures are scanned from these `pub fn` lines (`&str` / `&Url`).
//! Parse and format live in `url_core`, shared with the interpreter; the `url` crate does the parsing.

pub use crate::url_core::Url;

/// Parse an absolute or relative-with-base URL string.
pub fn parse(text: &str) -> Result<Url, String> {
    crate::url_core::parse(text)
}

/// Reconstruct a URL string from parsed parts.
pub fn format(u: &Url) -> String {
    crate::url_core::format(u)
}

/// Resolve `rel` against `base` (RFC 3986 join).
pub fn join(base: &str, rel: &str) -> Result<String, String> {
    let parsed = url::Url::parse(base).map_err(|e| e.to_string())?;
    let joined = parsed.join(rel).map_err(|e| e.to_string())?;
    Ok(joined.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_https_host() {
        let u = parse("https://example.com/path?q=1#top").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.path, "/path");
        assert_eq!(u.query.as_deref(), Some("q=1"));
        assert_eq!(u.fragment.as_deref(), Some("top"));
    }

    #[test]
    fn format_keeps_an_explicit_port() {
        let u = parse("https://example.com:8080/x?q=1").unwrap();
        assert_eq!(u.port, Some(8080));
        assert_eq!(format(&u), "https://example.com:8080/x?q=1");
        assert_eq!(parse("https://example.com:443/x").unwrap().port, None);
    }

    #[test]
    fn format_roundtrips_host_path() {
        let u = parse("https://example.com/a").unwrap();
        assert!(format(&u).contains("example.com"));
        assert!(format(&u).contains("/a"));
    }

    #[test]
    fn join_relative_path() {
        let out = join("https://example.com/dir/", "page").unwrap();
        assert_eq!(out, "https://example.com/dir/page");
    }

    #[test]
    fn parse_rejects_empty() {
        assert!(parse("").is_err());
    }
}
