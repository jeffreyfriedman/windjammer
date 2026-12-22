//! Entry point the std-surface gates in `tests/` use and no `wj` command calls (declared in docs/MODULE_MAP.toml
//! `[library_api]`); defined here so the dead-capability gate exempts exactly this and nothing else in `core_surface.rs`.

use super::core_surface::CoreSurface;

impl CoreSurface {
    /// [`Self::parse`] over the texts of a `std/rust_core.wji` and a `std/enumerable.wji` (the gates parse the files on disk,
    /// so a planted mistake in either is seen without rebuilding the compiler). The examples are kept.
    pub fn parse_sources(surface: &str, rows: &str) -> Self {
        Self::from_source(surface, rows, true)
    }
}
