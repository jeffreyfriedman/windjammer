//! Methods a `json::Value` has. The value is an opaque handle: everything else is a `json::` function
//! (`json::len(v)`, `json::get(v, "k")`), so `v.len()` is E0599 in a compiled build (WJ0015). `wj check` and the
//! interpreter both read this table, and a test in `interpreter/builtins/std_data.rs` holds the interpreter's
//! registrations to it.

/// Method names called on a `json::Value` with the dot. `clone` is the only registered one; the universal trait
/// methods (`to_string`, `eq`...) stay allowed by the checker's own list.
pub const JSON_VALUE_METHODS: &[&str] = &["clone"];

/// `json::` functions that return a `json::Value` directly.
pub const VALUE_PRODUCERS: &[&str] = &["object", "array", "null", "boolean", "number_i64", "json_string"];

/// `json::` functions that return a `json::Value` inside a `Result` or `Option` (a `?` or `unwrap` away).
pub const WRAPPED_PRODUCERS: &[&str] = &["parse", "get", "get_index"];

/// Whether `v.method()` exists on a `json::Value`.
pub fn is_json_value_method(method: &str) -> bool {
    JSON_VALUE_METHODS.contains(&method)
}

/// The `json::` function name of a path (`json::parse`, `std::json::parse`), when it is one.
pub fn json_fn(path: &str) -> Option<&str> {
    let (head, f) = path.rsplit_once("::")?;
    (head == "json" || head.ends_with("::json")).then_some(f)
}

/// Whether a type annotation names the json value type.
pub fn is_json_type(name: &str) -> bool {
    matches!(name, "json::Value" | "std::json::Value" | "serde_json::Value" | "Json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_types_are_told_apart() {
        assert_eq!(json_fn("json::parse"), Some("parse"));
        assert_eq!(json_fn("std::json::get"), Some("get"));
        assert_eq!(json_fn("other::parse"), None);
        assert_eq!(json_fn("parse"), None);
        assert!(is_json_type("json::Value"));
        assert!(!is_json_type("Card"));
        assert!(is_json_value_method("clone"));
        assert!(!is_json_value_method("len"));
    }
}
