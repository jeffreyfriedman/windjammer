//! The share-aware test loops the interpreter's test suites call and no `wj` command does (declared in
//! docs/MODULE_MAP.toml `[library_api]`). A child of `runner`, so the one loop they wrap and the handle of its
//! `--timeout` watchdog stay private to the runner: the handle is another type on wasm32, which has no clock.

use super::{run_specs_core, JitSwitches, ParseShare, SimRun, TestResult, TestSpec, WidthShare};

/// `run_specs_with` with the literal widths shared through `share` (`None`: every test analyzes its own
/// programs, as before). The share is the test runner's, passed to each test's interpreter (never a static).
pub fn run_specs_shared(
    specs: Vec<TestSpec>,
    sim: Option<SimRun>,
    crates: Option<crate::interpreter::crate_host::CrateHost>,
    share: Option<std::sync::Arc<WidthShare>>,
) -> Vec<TestResult> {
    run_specs_shared_with(specs, sim, crates, share, None)
}

/// `run_specs_shared` with the parsed files shared through `parse` as well (`parse_share.rs`).
pub fn run_specs_shared_with(
    specs: Vec<TestSpec>,
    sim: Option<SimRun>,
    crates: Option<crate::interpreter::crate_host::CrateHost>,
    width: Option<std::sync::Arc<WidthShare>>,
    parse: Option<std::sync::Arc<ParseShare>>,
) -> Vec<TestResult> {
    run_specs_core(
        specs,
        sim,
        crates,
        width,
        parse,
        JitSwitches::default(),
        None,
        None,
    )
    .0
}
