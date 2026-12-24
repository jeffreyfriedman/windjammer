//! Entry point of the resolver's test suites that no `wj` command calls (declared in docs/MODULE_MAP.toml `[library_api]`).

use super::Collected;

impl Collected<'_> {
    /// How many scope lookups this program computed (kept answers not counted): the work the glob-scaling gate bounds
    /// (tests/resolve_glob_scaling_test.rs).
    pub fn lookup_work(&self) -> usize {
        self.lookup_memo.computed.get() as usize
    }
}
