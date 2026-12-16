//! Portable keys for golden and record files built from a relative path.
//!
//! `Path::to_string_lossy()` keeps the OS separator, so a golden row built from it reads
//! `conformance/basics\arithmetic` on Windows and matches nothing recorded on macOS or Linux. A key is the path's
//! components joined with `/` on every OS.

use std::path::Path;

/// The key of a relative path: its components joined with `/`.
pub fn rel_key(rel: &Path) -> String {
    rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

#[test]
fn rel_key_joins_components_with_slash() {
    let p: std::path::PathBuf = ["a", "b", "c"].iter().collect();
    assert_eq!(rel_key(&p), "a/b/c");
    // Must-fail check: to_string_lossy() keeps the raw separators, so it returns "a//b/./c/" here and fails.
    assert_eq!(rel_key(Path::new("a//b/./c/")), "a/b/c");
}
