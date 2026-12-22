//! Entry points the test suites use but no `wj` command calls (declared in docs/MODULE_MAP.toml `[library_api]`): the
//! share-aware test loops of the interpreter runner, the literal-width text of one source, and the type-key counter.
//! The definitions live here so that the dead-capability gate exempts exactly these and nothing else in their modules.

use super::compiled_facts::{encode_widths, stored_literal_widths, WidthShare};
use super::engine::Interpreter;
use super::parse_share::ParseShare;
use super::runner::{run_specs_core, JitSwitches, SimRun, TestResult, TestSpec};
use std::collections::HashMap;

/// `run_specs_with` with the literal widths shared through `share` (`None`: every test analyzes its own
/// programs, as before). The share is the test runner's, passed to each test's interpreter (never a static).
pub fn run_specs_shared(
    specs: Vec<TestSpec>,
    sim: Option<SimRun>,
    crates: Option<super::crate_host::CrateHost>,
    share: Option<std::sync::Arc<WidthShare>>,
) -> Vec<TestResult> {
    run_specs_shared_with(specs, sim, crates, share, None)
}

/// `run_specs_shared` with the parsed files shared through `parse` as well (`parse_share.rs`).
pub fn run_specs_shared_with(
    specs: Vec<TestSpec>,
    sim: Option<SimRun>,
    crates: Option<super::crate_host::CrateHost>,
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
    )
    .0
}

/// The literal widths of `source` parsed as `file` with `renames`, as the store's text (`-`: no answer), through `share`
/// when given: the staleness gate compares a shared answer with a fresh one.
pub fn widths_text_of_source(
    share: Option<&WidthShare>,
    source: &str,
    file: &str,
    renames: &HashMap<String, String>,
) -> Option<String> {
    let program = super::loader::parse_source_renaming(source, file, renames).ok()?;
    let program: &'static crate::parser::Program<'static> = Box::leak(Box::new(program));
    let w = match share {
        Some(s) => s.get_or_compute(program, file),
        None => stored_literal_widths(program, file),
    };
    Some(encode_widths(w.as_ref()))
}

impl Interpreter {
    /// How many type keys this interpreter has worked out (the rest were remembered).
    pub fn type_key_builds(&self) -> u64 {
        self.type_key_memo.builds.get()
    }
}
