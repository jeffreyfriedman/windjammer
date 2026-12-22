//! Entry point the interpreter's share tests use and no `wj` command calls (declared in docs/MODULE_MAP.toml
//! `[library_api]`); defined here so the dead-capability gate exempts exactly this and nothing else in `interpreted.rs`.

use super::interpreted::specs_for;
use super::test_discovery;
use crate::interpreter::runner::TestSpec;
use anyhow::Result;
use std::path::Path;

/// Every test under `dir` as interpreter specs (the discovery `wj test --interpret` runs).
pub fn discover_specs(dir: &Path) -> Result<Vec<TestSpec>> {
    let fallback_dir = super::layout_detect::find_project_root(dir)?;
    Ok(specs_for(&test_discovery::discover(dir)?, None, &fallback_dir))
}
