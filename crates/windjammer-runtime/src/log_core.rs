//! The text of a `std::log` line with context, one body for both engines: the interpreter compiles this file too
//! (`#[path]` in src/interpreter/mod.rs).

/// The message of `log.info_with(message, key, value)` and its siblings
pub fn with_context(message: &str, key: &str, value: &str) -> String {
    format!("{message} {key}={value}")
}
