//! Entry point the interpreter's share tests use and no `wj` command calls (declared in docs/MODULE_MAP.toml
//! `[library_api]`); defined here so the dead-capability gate exempts exactly this and nothing else in `interpreted.rs`.

use super::interpreted::{specs_for, specs_for_in};
use super::test_discovery;
use crate::interpreter::runner::TestSpec;
use anyhow::Result;
use std::path::Path;

/// Every test under `dir` as interpreter specs (the discovery `wj test --interpret` runs).
pub fn discover_specs(dir: &Path) -> Result<Vec<TestSpec>> {
    Ok(specs_for(&test_discovery::discover(dir)?, None))
}

/// [`discover_specs`], with the work the durable-sites cache of the run did: how many projects it analyzed and its
/// file system counts (tests/durable_sites_cache_test.rs).
pub fn discover_specs_counted(dir: &Path) -> Result<(Vec<TestSpec>, usize, crate::module_system::fs_memo::WorkCounts)> {
    let mut cache = crate::check::durable_sites::SitesCache::new();
    let specs = specs_for_in(&test_discovery::discover(dir)?, None, &mut cache);
    let (analyses, counts) = crate::check::sites_cache_work(&cache);
    Ok((specs, analyses, counts))
}
