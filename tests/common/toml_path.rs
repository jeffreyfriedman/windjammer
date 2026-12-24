//! A path as a TOML string value, for tests that write a `wj.toml` or `Cargo.toml` with a path in it.
//!
//! `format!("path = \"{}\"", dir.display())` is wrong on Windows: `C:\Users\RUNNER~1\x` in a TOML basic string reads
//! `\U` as a unicode escape and the manifest does not parse. Use `format!("path = {}", toml_path(&dir))` instead.
//! The function is pure text with no `cfg`, so the Windows shapes are tested on every OS (`tests/toml_path_test.rs`),
//! and that file refuses a path interpolated into a basic string anywhere under `tests/`. Include with
//! `#[path = "common/toml_path.rs"] mod toml_path;`.
#![allow(dead_code)]

use std::path::Path;

/// `path` as a TOML string value, quotes included. A literal string (`'C:\Users\x'`) keeps the native path and needs
/// no escaping. A literal string cannot hold `'`, so a path with one becomes a basic string with `\` and `"` escaped.
/// Panics on a path no plain TOML string holds (a control character other than tab, such as a newline) or that is not
/// UTF-8.
pub fn toml_path(path: &Path) -> String {
    let s = path
        .to_str()
        .unwrap_or_else(|| panic!("{} is not UTF-8", path.display()));
    if let Some(c) = s.chars().find(|c| c.is_control() && *c != '\t') {
        panic!("{s:?} holds the control character {c:?}, which no plain TOML string value holds");
    }
    if !s.contains('\'') {
        return format!("'{s}'");
    }
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}
