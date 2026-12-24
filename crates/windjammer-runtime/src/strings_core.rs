//! `std::strings` functions with one body for both engines: the interpreter compiles this file too (`#[path]` in
//! src/interpreter/mod.rs). It uses only `std`.

/// Unicode scalar values in `s` (`len` counts bytes)
pub fn char_count(s: &str) -> usize {
    s.chars().count()
}

/// `s` with the first `count` occurrences of `from` replaced by `to`
pub fn replacen(s: &str, from: &str, to: &str, count: usize) -> String {
    s.replacen(from, to, count)
}

/// `s` written `n` times
pub fn repeat(s: &str, n: usize) -> String {
    s.repeat(n)
}
