//! `std::json` functions with one body for both engines: the interpreter compiles this file too (`#[path]` in
//! src/interpreter/mod.rs).

/// `s` as a JSON string value
pub fn json_string(s: &str) -> serde_json::Value {
    serde_json::Value::String(s.to_string())
}
