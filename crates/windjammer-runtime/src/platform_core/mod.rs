//! OS-specific file operations shared by the compiler and the runtime: ONE source compiled into both
//! (`src/platform.rs` includes this file with `#[path]`, as `src/interpreter/mod.rs` does for `net_core`), so the
//! interpreter and a compiled program flush files the same way on every OS (docs/design/platform-boundary.md).
//!
//! Each OS provides a whole item with the same signature; callers never branch on the OS.

use std::path::Path;

/// Flush a file's or directory's data and metadata to the storage device (fsync). Windows opens no directory as a
/// file, so a directory is a no-op there; a file needs write access to be flushed there.
#[cfg(windows)]
pub fn sync_path(p: &Path) -> std::io::Result<()> {
    if p.is_dir() {
        return Ok(());
    }
    std::fs::OpenOptions::new().write(true).open(p)?.sync_all()
}

/// Flush a file's or directory's data and metadata to the storage device (fsync); a directory opens read-only.
#[cfg(not(windows))]
pub fn sync_path(p: &Path) -> std::io::Result<()> {
    std::fs::File::open(p)?.sync_all()
}
