//! Encoding and decoding utilities
//!
//! Windjammer's `std::encoding` module maps to these functions.

use base64::{engine::general_purpose, Engine as _};

/// Base64 encode bytes
pub fn base64_encode(data: &[u8]) -> String {
    general_purpose::STANDARD.encode(data)
}

/// Base64 decode string
pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    general_purpose::STANDARD
        .decode(s)
        .map_err(|e| e.to_string())
}

/// Base64 encode a string (Windjammer `std::encoding::base64_encode_string`).
pub fn base64_encode_string(data: impl AsRef<str>) -> String {
    general_purpose::STANDARD.encode(data.as_ref().as_bytes())
}

/// Base64 decode to UTF-8 string (Windjammer `std::encoding::base64_decode_string`).
pub fn base64_decode_string(data: impl AsRef<str>) -> Result<String, String> {
    let bytes = general_purpose::STANDARD
        .decode(data.as_ref())
        .map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// Hex encode bytes
pub fn hex_encode(data: &[u8]) -> String {
    data.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Hex decode string
pub fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16))
        .collect::<Result<Vec<u8>, _>>()
        .map_err(|e| e.to_string())
}

/// Hex encode the UTF-8 bytes of a string (Windjammer `std::encoding::hex_encode_string`).
pub fn hex_encode_string(data: impl AsRef<str>) -> String {
    hex_encode(data.as_ref().as_bytes())
}

/// Hex decode to a string (Windjammer `std::encoding::hex_decode_string`): the bytes must be UTF-8.
pub fn hex_decode_string(s: &str) -> Result<String, String> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return Err(format!("invalid hex string: {s:?}"));
    }
    let bytes = hex_decode(s)?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// Decode UTF-8 bytes to a string (Windjammer `std::encoding::utf8_decode`). Invalid UTF-8 is an error naming the
/// first bad byte's index; nothing is replaced. Takes the bytes by value, so a valid buffer becomes the string without a copy.
pub fn utf8_decode(data: Vec<u8>) -> Result<String, String> {
    String::from_utf8(data).map_err(|e| e.to_string())
}

/// URL-encode a string (Windjammer `std::encoding::url_encode`).
pub fn url_encode(data: impl AsRef<str>) -> String {
    urlencoding::encode(data.as_ref()).into_owned()
}

/// URL-decode a string (Windjammer `std::encoding::url_decode`).
pub fn url_decode(data: impl AsRef<str>) -> Result<String, String> {
    urlencoding::decode(data.as_ref())
        .map(|s| s.into_owned())
        .map_err(|e| e.to_string())
}

/// URL-encode a component (same percent-encoding as `url_encode` on native).
pub fn url_encode_component(data: impl AsRef<str>) -> String {
    url_encode(data)
}

/// URL-decode a component (same as `url_decode` on native).
pub fn url_decode_component(data: impl AsRef<str>) -> Result<String, String> {
    url_decode(data)
}

/// Parse `application/x-www-form-urlencoded` into ordered `(key, value)` pairs.
/// Repeated keys are preserved (unlike `http::parse_query_string`'s last-wins map).
///
/// An optional leading `?` is stripped (query-string / form body parity —
/// `STDLIB_FORM_HANDOFF.md` / P3.535). `url::form_urlencoded` alone would treat
/// `"?a=1"` as key `"?a"`.
pub fn form_parse(text: &str) -> Vec<(String, String)> {
    let text = text.strip_prefix('?').unwrap_or(text);
    url::form_urlencoded::parse(text.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// Serialize ordered pairs as `application/x-www-form-urlencoded`.
pub fn form_stringify(pairs: &[(String, String)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .finish()
}

#[cfg(test)]
mod tests {
    #[test]
    fn hex_string_round_trip() {
        assert_eq!(super::hex_encode_string("hi"), "6869");
        assert_eq!(super::hex_decode_string("6869").unwrap(), "hi");
        assert!(super::hex_decode_string("686").is_err());
        assert!(super::hex_decode_string("zz").is_err());
        assert!(super::hex_decode_string("ff").is_err());
    }

    use super::*;

    #[test]
    fn test_base64() {
        let data = b"hello world";
        let encoded = base64_encode(data);
        let decoded = base64_decode(&encoded).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn test_hex() {
        let data = b"test";
        let encoded = hex_encode(data);
        assert_eq!(encoded, "74657374");
        let decoded = hex_decode(&encoded).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn form_parse_preserves_repeated_keys() {
        let pairs = form_parse("a=1&a=2&b=3");
        assert_eq!(
            pairs,
            vec![
                ("a".to_string(), "1".to_string()),
                ("a".to_string(), "2".to_string()),
                ("b".to_string(), "3".to_string()),
            ]
        );
    }

    /// P3.535 / STDLIB_FORM_HANDOFF: optional leading `?` is not part of the key.
    #[test]
    fn form_parse_strips_optional_leading_question() {
        assert_eq!(
            form_parse("?a=1"),
            vec![("a".to_string(), "1".to_string())],
            "form_parse(\"?a=1\") must yield key \"a\", not \"?a\""
        );
        assert_eq!(
            form_parse("a=1"),
            vec![("a".to_string(), "1".to_string())],
            "no leading ? must still parse"
        );
    }

    #[test]
    fn form_stringify_roundtrip() {
        let pairs = vec![
            ("q".to_string(), "hello world".to_string()),
            ("n".to_string(), "1".to_string()),
        ];
        let text = form_stringify(&pairs);
        assert_eq!(form_parse(&text), pairs);
    }
}
