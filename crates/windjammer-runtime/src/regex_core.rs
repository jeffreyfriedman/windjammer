//! `std::regex` functions with one body for both engines: the interpreter compiles this file too (`#[path]` in
//! src/interpreter/mod.rs).

use regex::{Regex, RegexBuilder};

/// The compiled pattern, or the message of the regex engine
pub fn compile(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|e| e.to_string())
}

/// `compile`, matching letters of either case
pub fn compile_case_insensitive(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(pattern).case_insensitive(true).build().map_err(|e| e.to_string())
}
