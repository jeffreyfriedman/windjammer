//! `wj test --interpret`: the same discovery, filtering and reporting rules as the compiled run,
//! executing the discovered tests in the interpreter instead of compiling them.
//!
//! Discovery is `test_discovery::discover` (one implementation for both modes); only the
//! execution step differs. `--list`, `--filter`, `--allow-empty` and the "no tests found" error are
//! shared with the compiled path.

use super::test_discovery::{self, Discovery};
use super::test_extraction::TestScope;
use super::test_harness::select_files;
use crate::interpreter::runner::{report_tests, TestSpec};
use anyhow::Result;
use std::path::Path;

/// The discovered tests as interpreter specs, filtered like the compiled run (a test is selected
/// when its name or display path contains the filter).
pub fn specs_for(discovery: &Discovery, filter: Option<&str>) -> Vec<TestSpec> {
    let mut sites: std::collections::HashMap<std::path::PathBuf, Vec<(std::path::PathBuf, usize, usize)>> = std::collections::HashMap::new();
    select_files(&discovery.files, filter)
        .into_iter()
        .flat_map(|f| f.tests.iter())
        .filter(|t| filter.map_or(true, |p| t.name.contains(p) || t.display_name().contains(p)))
        .map(|t| TestSpec {
            file: t.file.clone(),
            name: t.name.clone(),
            display_name: t.display_name(),
            mods: match &t.scope {
                TestScope::InlineMod(p) => p.clone(),
                _ => Vec::new(),
            },
            assoc: match &t.scope {
                TestScope::Assoc(ty) => Some(ty.clone()),
                _ => None,
            },
            durable_sites: sites.entry(t.file.clone()).or_insert_with(|| crate::check::durable_sites::discover(&t.file).unwrap_or_default()).clone(),
        })
        .collect()
}

/// Every test under `dir` as interpreter specs (the discovery `wj test --interpret` runs).
pub fn discover_specs(dir: &Path) -> Result<Vec<TestSpec>> {
    Ok(specs_for(&test_discovery::discover(dir)?, None))
}

/// Entry point of `wj test --interpret`. Exits the process with the test status on failure. `crates`: the crate host
/// for the project's Rust crate calls (ADR-0031), built by the caller (`cli::crate_host_build::host_for_path`). `switches`: the interpreter switches of `wj run`
/// (`--jit-debug`, `--for-mut-lower`, `--jit-inline-step`), applied to every test's interpreter.
pub fn run_interpreted(
    path: Option<&Path>,
    filter: Option<&str>,
    list: bool,
    allow_empty: bool,
    json: bool,
    sim: Option<crate::interpreter::runner::SimRun>,
    crates: Option<crate::interpreter::crate_host::CrateHost>,
    switches: crate::interpreter::runner::JitSwitches,
) -> Result<()> {
    let test_dir = path.unwrap_or_else(|| Path::new("."));
    if !test_dir.exists() {
        anyhow::bail!("Test path does not exist: {:?}", test_dir);
    }
    let discovery = test_discovery::discover(test_dir)?;
    // a file that does not parse is skipped and reported; the other files' tests still run, and the run still ends
    // non-zero (`finish`), so a skipped file can never turn the result silently green
    let skipped = discovery.error_summary_opt();
    if let Some(s) = &skipped {
        eprint!("warning: skipped, {s}");
    }
    if list {
        super::print_listing(&discovery, json);
        return finish(&skipped, 0);
    }
    if discovery.test_count() == 0 {
        if skipped.is_some() {
            return finish(&skipped, 0);
        }
        return super::report_no_tests(test_dir, allow_empty, json);
    }
    let specs = specs_for(&discovery, filter);
    if specs.is_empty() {
        let f = filter.unwrap_or_default();
        if allow_empty {
            println!("No tests match filter {f:?} (--allow-empty).");
            return finish(&skipped, 0);
        }
        anyhow::bail!(
            "filter {f:?} matched none of the {} discovered test(s); use `wj test --list` to see them, or --allow-empty",
            discovery.test_count()
        );
    }
    // what stops the compiled tests before code is generated stops the interpreted ones before any runs
    crate::check::build_gates::stop_tests(specs.iter().map(|s| s.file.as_path()))?;
    let results = crate::interpreter::runner::run_specs_with(specs, sim, crates, switches);
    if json {
        let failed = results.iter().filter(|r| !r.passed).count();
        let tests: Vec<_> = results
            .iter()
            .map(|r| serde_json::json!({ "file": r.file.display().to_string(), "name": r.name, "passed": r.passed, "message": r.message }))
            .collect();
        let doc = serde_json::json!({
            "mode": "interpreted",
            "success": failed == 0 && skipped.is_none(),
            "skipped_files": discovery.errors.iter().map(|e| serde_json::json!({ "file": e.path.display().to_string(), "message": e.message })).collect::<Vec<_>>(),
            "passed": results.len() - failed,
            "failed": failed,
            "tests": tests,
        });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
        return finish(&skipped, if failed > 0 { 1 } else { 0 });
    }
    let code = report_tests(&results);
    finish(&skipped, code)
}

/// End the run: exit non-zero when a test failed (`code`) or a file was skipped, else return.
fn finish(skipped: &Option<String>, code: i32) -> Result<()> {
    if skipped.is_some() {
        eprintln!("FAILED: the files above were skipped, so the run is incomplete");
    }
    if code != 0 || skipped.is_some() {
        std::process::exit(if code != 0 { code } else { 1 });
    }
    Ok(())
}
