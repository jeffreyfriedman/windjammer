//! Entry points the resolver's test suites use but no `wj` command calls (declared in docs/MODULE_MAP.toml
//! `[library_api]`): the work count of the lookup memo and a resolve with the memo off.

use super::{collect, Collected, ParsedFile, ResolvedProgram};

impl Collected<'_> {
    /// How many scope lookups and glob resolutions this program computed (memo hits not counted): the work the
    /// glob-scaling gate bounds (tests/resolve_glob_scaling_test.rs).
    pub fn lookup_work(&self) -> usize {
        self.lookup_memo.computed.get()
    }
}

/// [`super::resolve_program`] with the lookup memo (`guard.rs`) off: nothing is stored, so every lookup is computed
/// afresh. The memo must not change an answer; tests/resolve_memo_equivalence_test.rs compares the two.
pub fn resolve_program_unmemoized<'a>(files: &[ParsedFile<'a>]) -> ResolvedProgram<'a> {
    let collected = collect::collect(files);
    collected.lookup_memo.off.set(true);
    super::resolve_collected(collected, &[], None, false)
}
