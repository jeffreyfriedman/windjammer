//! The system temporary directory, per target: part of the platform interface (docs/design/platform-boundary.md).
//!
//! `caps_core::grant::temp_dir` falls back to it when the grant has no scratch directory. caps_core is one source compiled
//! into both the runtime and the compiler (`ir::effect_facts::model`), so `caps_core/mod.rs` includes this file with
//! `#[path]`: the same item is reachable from both include sites, under the same `super::` path.
//!
//! Each target provides a whole item with the same signature; callers never branch on the target.

use std::path::PathBuf;

/// The system temporary directory.
#[cfg(not(target_arch = "wasm32"))]
pub fn system_temp_dir() -> PathBuf {
    std::env::temp_dir()
}

/// The virtual `/tmp`: wasm32 has no system temp directory (`std::env::temp_dir` panics there).
#[cfg(target_arch = "wasm32")]
pub fn system_temp_dir() -> PathBuf {
    PathBuf::from("/tmp")
}
