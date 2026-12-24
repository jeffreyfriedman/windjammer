//! Package management foundation (WJ-PKG-01).
//!
//! Manifest parsing for `wj.toml`. Dependency resolution and a registry client are design-only
//! (ADR-0010, WJ-PKG-01): the earlier stubs made no network calls and were removed.

/// Directories wj itself writes into a package (generated output and caches); the content hash of a package ignores them.
pub const WJ_OUTPUT_DIRS: [&str; 2] = ["build", ".wj-cache"];
/// The marker file wj leaves while a build is in progress.
pub const WJ_BUILDING_MARKER: &str = ".wj-building";

pub mod entry;
pub mod graph;
pub mod lock;
pub mod path_deps;
pub mod manifest;
pub mod own_rust;
pub mod rust_surface;
pub mod rust_surface_gen;

pub use entry::Entry;
pub use manifest::{Dependency, PackageManifest};
