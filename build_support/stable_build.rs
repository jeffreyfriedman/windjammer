//! Rerun-stability helpers shared by `build.rs` and `tests/build_rerun_stability_test.rs` (via `#[path]`).
//!
//! The crate recompiles (minutes) when a file its sources `include!` gets a newer mtime, so generated files
//! are written only when their content changes (`write_if_changed`). `build.rs` does not query git at all;
//! the test file holds the read-only git helper it uses to prove that git queries leave `.git/index` alone.

use std::path::Path;

/// Write `content` to `path` unless the file already holds exactly that. Returns whether it wrote.
pub fn write_if_changed(path: &Path, content: &str) -> std::io::Result<bool> {
    if std::fs::read(path).is_ok_and(|existing| existing == content.as_bytes()) {
        return Ok(false);
    }
    std::fs::write(path, content)?;
    Ok(true)
}
