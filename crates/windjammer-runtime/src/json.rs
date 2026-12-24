//! JSON serialization and deserialization
//!
//! Windjammer's `std::json` module maps to these functions.

use serde::{Deserialize, Serialize};
/// Public JSON value type for Windjammer `std::json::Value` formals.
pub use serde_json::Value;

/// Parse JSON string into a Value
pub fn parse(s: &str) -> Result<Value, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

/// Deserialize JSON into any type implementing `Deserialize`.
///
/// Errors follow ADR-0027: `<JSONPath>: <message> at line L column C` (`$.home.city: missing field ...`),
/// the same text the interpreter produces.
pub fn parse_string<T: for<'de> Deserialize<'de>>(s: impl AsRef<str>) -> Result<T, String> {
    let mut de = serde_json::Deserializer::from_str(s.as_ref());
    match serde_path_to_error::deserialize(&mut de) {
        Ok(v) => de.end().map(|_| v).map_err(|e| format!("$: {e}")),
        Err(e) => Err(format!("{}: {}", json_path(e.path()), e.inner())),
    }
}

/// `$`, `$.home.city`, `$.tags[2]`, `$["odd key"]` (mirrored by the interpreter's `json_codec::json_path`).
pub(crate) fn json_path(p: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;
    let mut out = String::from("$");
    for seg in p.iter() {
        match seg {
            Segment::Seq { index } => out.push_str(&format!("[{index}]")),
            Segment::Map { key } | Segment::Enum { variant: key } => {
                if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    out.push('.');
                    out.push_str(key);
                } else {
                    out.push_str(&format!("[{}]", serde_json::to_string(key).unwrap_or_default()));
                }
            }
            Segment::Unknown => out.push_str(".?"),
        }
    }
    out
}

/// Serialize a typed value to compact JSON string.
pub fn to_string<T: Serialize>(value: T) -> Result<String, String> {
    serde_json::to_string(&value).map_err(|e| e.to_string())
}

/// Serialize a typed value to pretty-printed JSON string.
pub fn to_string_pretty<T: Serialize>(value: T) -> Result<String, String> {
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}

/// Convert Value to JSON string
pub fn stringify(value: &Value) -> Result<String, String> {
    serde_json::to_string(value).map_err(|e| e.to_string())
}

/// Convert Value to pretty-printed JSON string
pub fn stringify_pretty(value: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(value).map_err(|e| e.to_string())
}

/// Create a JSON object (map)
pub fn object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// Create a JSON array
pub fn array() -> Value {
    Value::Array(Vec::new())
}

/// Create a JSON null value
pub fn null() -> Value {
    Value::Null
}

/// Create a JSON boolean value
pub fn boolean(b: bool) -> Value {
    Value::Bool(b)
}

/// Create a JSON number value from i64
pub fn number_i64(n: i64) -> Value {
    Value::Number(n.into())
}

/// Create a JSON number value from f64
pub fn number_f64(n: f64) -> Result<Value, String> {
    serde_json::Number::from_f64(n)
        .map(Value::Number)
        .ok_or_else(|| "Invalid number".to_string())
}

/// Create a JSON string value
pub fn string(s: &str) -> Value {
    Value::String(s.to_string())
}

/// Get value from object by key (owned; matches WJ `Option<Value>`).
pub fn get(value: &Value, key: &str) -> Option<Value> {
    value.get(key).cloned()
}

/// Type predicates (Windjammer `std::json` surface)
pub fn is_object(value: &Value) -> bool {
    value.is_object()
}

pub fn is_array(value: &Value) -> bool {
    value.is_array()
}

pub fn is_string(value: &Value) -> bool {
    value.is_string()
}

pub fn is_number(value: &Value) -> bool {
    value.is_number()
}

pub fn is_bool(value: &Value) -> bool {
    value.is_boolean()
}

pub fn is_null(value: &Value) -> bool {
    value.is_null()
}

/// Value coercions
pub fn as_str(value: &Value) -> Option<String> {
    value.as_str().map(|s| s.to_string())
}

pub fn as_i64(value: &Value) -> Option<i64> {
    value.as_i64()
}

pub fn as_f64(value: &Value) -> Option<f64> {
    value.as_f64()
}

pub fn as_bool(value: &Value) -> Option<bool> {
    value.as_bool()
}

/// Get string from object by key
pub fn get_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str().map(|s| s.to_string()))
}

/// Get number from object by key  
pub fn get_number(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(|v| v.as_f64())
}

/// Get boolean from object by key
pub fn get_bool(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(|v| v.as_bool())
}

/// Set value in object by key
pub fn set(value: &mut Value, key: &str, new_value: Value) -> Result<(), String> {
    if let Some(obj) = value.as_object_mut() {
        obj.insert(key.to_string(), new_value);
        Ok(())
    } else {
        Err("Value is not an object".to_string())
    }
}

/// Get length of array or object
pub fn len(value: &Value) -> usize {
    match value {
        Value::Array(arr) => arr.len(),
        Value::Object(obj) => obj.len(),
        _ => 0,
    }
}

/// Check if array or object is empty
pub fn is_empty(value: &Value) -> bool {
    len(value) == 0
}

/// Get array element by index (owned; matches WJ `Option<Value>`).
pub fn get_index(value: &Value, index: usize) -> Option<Value> {
    value.get(index).cloned()
}

/// Object field names (empty when `value` is not an object).
pub fn keys(value: &Value) -> Vec<String> {
    match value.as_object() {
        Some(map) => map.keys().cloned().collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// splitmix64: a fixed-seed generator, so a failure names a reproducible input.
    struct Bits(u64);
    impl Bits {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
    }

    /// Decodes `text` as a one-element JSON array of f64 and compares the bits with `str::parse::<f64>`,
    /// which core guarantees to be correctly rounded.
    fn assert_decodes_correctly_rounded(text: &str) {
        let want: f64 = text.parse().unwrap();
        let got: Vec<f64> = parse_string(format!("[{text}]")).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(got[0].to_bits(), want.to_bits(), "{text} decoded to {:?}, correctly rounded is {want:?}", got[0]);
    }

    /// Hand-picked cases: the reported one-ulp miss, the range ends, the smallest normal, halfway cases.
    #[test]
    fn test_parse_string_f64_is_correctly_rounded() {
        for text in [
            "1.3591198625000003", "0.1", "5e-324", "1.7976931348623157e308", "2.2250738585072014e-308",
            "2.2250738585072011e-308", "9007199254740993", "1e23", "8.41e21", "0.12345678901234567", "-0.0",
            "4.9406564584124654e-324", "2.4703282292062327e-324", "2.4703282292062328e-324",
        ] {
            assert_decodes_correctly_rounded(text);
        }
    }

    /// Property: for random f64 bit patterns, every way of writing the value decodes back to the same bits,
    /// and so does a random digit string with a random exponent (the general correctly rounded case).
    #[test]
    fn test_parse_string_f64_property_random_bit_patterns() {
        let mut rng = Bits(0x5EED_A8B7_F100_0001);
        let mut checked = 0;
        while checked < 20_000 {
            let x = f64::from_bits(rng.next());
            if !x.is_finite() {
                continue;
            }
            // Shortest round-trip text, scientific, and 17 significant digits (not shortest).
            for text in [format!("{x:?}"), format!("{x:e}"), format!("{x:.16e}")] {
                let got: Vec<f64> = parse_string(format!("[{text}]")).unwrap_or_else(|e| panic!("{text}: {e}"));
                assert_eq!(got[0].to_bits(), x.to_bits(), "{text} decoded to {:?}, want {x:?} (bits {:#018x})", got[0], x.to_bits());
            }
            // Encode then decode: the writer's text must come back as the same bits.
            let enc = to_string(vec![x]).expect("encode");
            let back: Vec<f64> = parse_string(&enc).expect("decode");
            assert_eq!(back[0].to_bits(), x.to_bits(), "{enc} decoded to {:?}, want {x:?}", back[0]);
            checked += 1;
        }
        // Random decimal strings: 1 to 25 significant digits, exponent from -330 to 299 (no overflow).
        for _ in 0..20_000 {
            let r = rng.next();
            let digits = 1 + (r % 25) as usize;
            let mut mantissa = String::with_capacity(digits);
            let mut d = rng.next();
            for i in 0..digits {
                if i > 0 && i % 19 == 0 {
                    d = rng.next();
                }
                mantissa.push(char::from(b'0' + (d % 10) as u8));
                d /= 10;
            }
            let exp = ((r >> 8) % 630) as i64 - 330;
            let sign = if (r >> 20) & 1 == 1 { "-" } else { "" };
            let text = format!("{sign}{}.{}e{exp}", &mantissa[..1], &mantissa[1..]).replace(".e", "e");
            assert_decodes_correctly_rounded(&text);
        }
    }

    #[test]
    fn test_parse_string_typed() {
        #[derive(Debug, Deserialize, PartialEq)]
        struct Payload {
            name: String,
            age: i64,
        }
        let payload: Payload = parse_string(r#"{"name":"Alice","age":30}"#).expect("parse");
        assert_eq!(payload.name, "Alice");
        assert_eq!(payload.age, 30);
    }

    #[test]
    fn test_to_string_typed() {
        #[derive(Serialize)]
        struct User {
            name: String,
            age: i64,
        }
        let user = User {
            name: "Bob".to_string(),
            age: 25,
        };
        let json = to_string(user).expect("serialize");
        assert!(json.contains("\"name\":\"Bob\""));
        assert!(json.contains("\"age\":25"));
    }

    #[test]
    fn test_to_string_pretty_typed() {
        #[derive(Serialize)]
        struct Config {
            host: String,
            port: i64,
        }
        let cfg = Config {
            host: "localhost".to_string(),
            port: 8080,
        };
        let json = to_string_pretty(cfg).expect("serialize pretty");
        assert!(json.contains('\n'));
        assert!(json.contains("\"host\": \"localhost\""));
    }

    #[test]
    fn test_serialize_deserialize_roundtrip() {
        #[derive(Debug, Serialize, Deserialize, PartialEq)]
        struct Point {
            x: i64,
            y: i64,
        }
        let original = Point { x: 42, y: 99 };
        let json = to_string(&original).expect("serialize");
        let restored: Point = parse_string(&json).expect("deserialize");
        assert_eq!(original, restored);
    }

    #[test]
    fn test_parse_stringify() {
        let json_str = r#"{"name":"Alice","age":30}"#;
        let value = parse(json_str).unwrap();
        let result = stringify(&value).unwrap();

        // Parse both to compare (order might differ)
        let original: serde_json::Value = serde_json::from_str(json_str).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(original, parsed);
    }

    #[test]
    fn test_constructors() {
        assert_eq!(null(), Value::Null);
        assert_eq!(boolean(true), Value::Bool(true));
        assert_eq!(string("test"), Value::String("test".to_string()));
        assert!(matches!(number_i64(42), Value::Number(_)));
    }

    #[test]
    fn test_pretty_print() {
        let value = parse(r#"{"a":1,"b":2}"#).unwrap();
        let pretty = stringify_pretty(&value).unwrap();
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("  "));
    }

    #[test]
    fn test_keys_lists_object_fields() {
        let value = parse(r#"{"b":2,"a":1}"#).unwrap();
        let mut field_names = keys(&value);
        field_names.sort();
        assert_eq!(field_names, vec!["a".to_string(), "b".to_string()]);
        assert!(keys(&null()).is_empty());
    }

    #[test]
    fn test_get() {
        let json = r#"{"name": "Alice", "age": 30, "active": true}"#;
        let value = parse(json).unwrap();

        assert!(get(&value, "name").is_some());
        assert_eq!(get_string(&value, "name"), Some("Alice".to_string()));
        assert_eq!(get_number(&value, "age"), Some(30.0));
        assert_eq!(get_bool(&value, "active"), Some(true));
    }

    #[test]
    fn test_set() {
        let json = r#"{"name": "Alice"}"#;
        let mut value = parse(json).unwrap();

        let new_name = string("Bob");
        let result = set(&mut value, "name", new_name);
        assert!(result.is_ok());
        assert_eq!(get_string(&value, "name"), Some("Bob".to_string()));
    }

    #[test]
    fn test_len_is_empty() {
        let json_array = r#"[1, 2, 3, 4, 5]"#;
        let value_array = parse(json_array).unwrap();
        assert_eq!(len(&value_array), 5);
        assert!(!is_empty(&value_array));

        let json_object = r#"{"a": 1, "b": 2}"#;
        let value_object = parse(json_object).unwrap();
        assert_eq!(len(&value_object), 2);
        assert!(!is_empty(&value_object));

        let empty_array = array();
        assert_eq!(len(&empty_array), 0);
        assert!(is_empty(&empty_array));
    }

    #[test]
    fn test_type_predicates_and_coercions() {
        let value = parse(r#"{"name":"Alice","age":30,"active":true,"nil":null}"#).unwrap();
        assert!(is_object(&value));
        assert!(!is_array(&value));

        let name = get(&value, "name").unwrap();
        assert!(is_string(&name));
        assert_eq!(as_str(&name), Some("Alice".to_string()));

        let age = get(&value, "age").unwrap();
        assert!(is_number(&age));
        assert_eq!(as_i64(&age), Some(30));

        let active = get(&value, "active").unwrap();
        assert!(is_bool(&active));
        assert_eq!(as_bool(&active), Some(true));

        let nil = get(&value, "nil").unwrap();
        assert!(is_null(&nil));
    }
}
