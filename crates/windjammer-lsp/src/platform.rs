//! The one place this crate branches on the operating system (docs/design/platform-boundary.md).

use std::path::PathBuf;

/// Default cache file path from the environment, or `None` when the variable the OS uses is unset.
#[cfg(target_os = "linux")]
pub fn default_cache_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    Some(PathBuf::from(home).join(".cache/windjammer-lsp/cache.bin"))
}

#[cfg(target_os = "macos")]
pub fn default_cache_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    Some(PathBuf::from(home).join("Library/Caches/windjammer-lsp/cache.bin"))
}

#[cfg(target_os = "windows")]
pub fn default_cache_path() -> Option<PathBuf> {
    let local_app_data = std::env::var("LOCALAPPDATA").ok()?;
    Some(PathBuf::from(local_app_data).join("windjammer-lsp\\cache.bin"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn default_cache_path() -> Option<PathBuf> {
    None
}
