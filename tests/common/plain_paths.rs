//! Path spellings that other programs accept: a canonical Windows path without its verbatim prefix, and the `file://`
//! URL of a path.
//!
//! Both are pure text functions with no `cfg`, so the Windows shapes are tested on every OS (`tests/plain_paths_test.rs`).
//! Test code never writes a `file://` URL by hand: the same test file scans for that. Include with
//! `#[path = "common/plain_paths.rs"] mod plain_paths;`, or use `Scratch`, whose paths are already plain.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// Longest path, in UTF-16 units, that the Win32 file functions take without the verbatim prefix (`MAX_PATH` less the NUL).
const MAX_PLAIN_UNITS: usize = 259;

/// `path` without the verbatim prefix that `canonicalize` puts on Windows paths: `\\?\C:\dir` is `C:\dir` and
/// `\\?\UNC\host\share\dir` is `\\host\share\dir`. Only a path that means the same without the prefix loses it: Win32
/// rewrites a plain path (`a.` is `a`, `/` separates, `NUL` is a device, 260 units is too long), so a path it would
/// rewrite is returned as it is. So is every other path; no absolute Unix path starts with the prefix.
///
/// `windjammer::platform::plain_path` is the compiler's own, narrower rule: drive paths only, and no such checks.
pub fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(without_verbatim_prefix) {
        Some(text) => PathBuf::from(text),
        None => path,
    }
}

fn without_verbatim_prefix(text: &str) -> Option<String> {
    let rest = text.strip_prefix(r"\\?\")?;
    let (plain, names) = if let Some(share) = rest.strip_prefix(r"UNC\") {
        share.split_once('\\')?; // a host alone is not a path
        (format!(r"\\{share}"), share)
    } else {
        let drive = has_drive(rest) && rest[2..].starts_with('\\');
        (drive.then(|| rest.to_string())?, &rest[3..])
    };
    let survives = names.is_empty() || names.split('\\').all(is_plain_name);
    (survives && plain.encode_utf16().count() <= MAX_PLAIN_UNITS).then_some(plain)
}

/// Does `text` start with `C:\` or `C:/`?
fn has_drive(text: &str) -> bool {
    matches!(text.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

/// Is `name` a file name that Win32 takes literally in a plain path?
fn is_plain_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let numbered = |device: &str| {
        stem.strip_prefix(device).is_some_and(|n| {
            n.chars().count() == 1 && n.contains(|c: char| c.is_ascii_digit() || "¹²³".contains(c))
        })
    };
    let device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
        || numbered("COM")
        || numbered("LPT");
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || r#"/<>:"|?*"#.contains(c))
        && !device
}

/// The `file://` URL of the absolute path `path`: `file:///tmp/x`, `file:///C:/tmp/x`, `file://host/share/x`. Bytes that
/// mean something else in a URL are percent-encoded; git decodes them. The text holds no backslash, so it can also stand
/// in a TOML string. Panics on a path that no `file://` URL names (relative, not UTF-8, or verbatim for a reason).
pub fn file_url(path: &Path) -> String {
    let path = plain(path.to_path_buf());
    let text = path
        .to_str()
        .unwrap_or_else(|| panic!("no file:// URL for {path:?}: not UTF-8"));
    let (start, rest) = if text.starts_with('/') {
        ("file://", text.to_string()) // Unix, where a backslash is part of a name
    } else if has_drive(text) {
        ("file:///", text.replace('\\', "/"))
    } else {
        let share = text
            .strip_prefix(r"\\")
            .filter(|s| !s.starts_with(['?', '.', '\\']));
        (
            "file://",
            share
                .unwrap_or_else(|| panic!("no file:// URL for {path:?}: not a plain absolute path"))
                .replace('\\', "/"),
        )
    };
    let mut url = start.to_string();
    for b in rest.bytes() {
        if b.is_ascii_alphanumeric() || b"/:-._~".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

/// `path` with forward slashes and no verbatim prefix: the spelling that survives being written into a TOML basic string or
/// a Windjammer string literal, where a raw `C:\Users\...` makes `\U` an escape. A no-op on Unix.
fn forward_slashes(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/")
}

/// `path` spelled for a TOML basic string ("...") in a generated `wj.toml` or `Cargo.toml`.
pub fn path_to_toml_string(path: &Path) -> String {
    forward_slashes(path)
}

/// `path` spelled to sit between the quotes of a Windjammer string literal in generated source: forward slashes, then the
/// characters the lexer reads specially in a string escaped (`"` as `\"`, and `$` as `$$` since `${` starts an interpolation).
/// Only those two need it: the lexer's other escapes start with the `\` that is already gone, and a bare `{` is plain text.
pub fn path_to_wj_string_literal(path: &Path) -> String {
    forward_slashes(path).replace('"', "\\\"").replace('$', "$$")
}
