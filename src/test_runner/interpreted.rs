//! `wj test --interpret`: the same discovery, filtering and reporting rules as the compiled run,
//! executing the discovered tests in the interpreter instead of compiling them.
//!
//! Discovery is `test_discovery::discover` (one implementation for both modes); only the
//! execution step differs. `--list`, `--filter`, `--allow-empty` and the "no tests found" error are
//! shared with the compiled path.

use super::test_discovery::{self, Discovery};
use super::test_extraction::TestScope;
use super::test_harness::select_files;
use crate::interpreter::runner::TestSpec;
use anyhow::Result;
use std::path::Path;

/// The discovered tests as interpreter specs, filtered like the compiled run (a test is selected
/// when its name or display path contains the filter).
pub fn specs_for(discovery: &Discovery, filter: Option<&str>) -> Vec<TestSpec> {
    // one cache for the run: each test file's program is walked once and each project analyzed once
    specs_for_in(discovery, filter, &mut crate::check::durable_sites::SitesCache::new())
}

/// [`specs_for`] with the run's durable-sites cache passed in (the gate reads its counts afterwards:
/// tests/durable_sites_cache_test.rs).
pub(super) fn specs_for_in(discovery: &Discovery, filter: Option<&str>, cache: &mut crate::check::durable_sites::SitesCache) -> Vec<TestSpec> {
    let mut sites: std::collections::HashMap<std::path::PathBuf, Vec<crate::check::durable_sites::Site>> = std::collections::HashMap::new();
    select_files(&discovery.files, filter)
        .into_iter()
        .flat_map(|f| f.tests.iter())
        .filter(|t| filter.is_none_or(|p| t.name.contains(p) || t.display_name().contains(p)))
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
            durable_sites: sites.entry(t.file.clone()).or_insert_with(|| cache.discover(&t.file).unwrap_or_default()).clone(),
        })
        .collect()
}

pub use super::test_api::{discover_specs, discover_specs_counted};

/// Entry point of `wj test --interpret`. Exits the process with the test status on failure. `crates`: the crate host
/// for the project's Rust crate calls (ADR-0031), built by the caller (`cli::crate_host_build::host_for_path`). `switches`: the interpreter switches of `wj run`
/// (`--jit-debug`, `--for-mut-lower`, `--jit-inline-step`), applied to every test's interpreter.
/// `timeout`: `--timeout`, a test still running after it stops the run, naming the test and its file.
pub fn run_interpreted(
    path: Option<&Path>,
    filter: Option<&str>,
    list: bool,
    allow_empty: bool,
    json: bool,
    sim: Option<crate::interpreter::runner::SimRun>,
    crates: Option<crate::interpreter::crate_host::CrateHost>,
    switches: crate::interpreter::runner::JitSwitches,
    timeout: Option<std::time::Duration>,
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
    if !json {
        say(format!("checking {} test file(s) before running {} test(s)", distinct_files(&specs), specs.len()));
    }
    crate::check::build_gates::stop_tests(specs.iter().map(|s| s.file.as_path()))?;
    // text mode: each test's line is printed as the test ends, so a long run shows its progress
    let progress: Option<crate::interpreter::runner::Progress> = (!json).then(|| {
        Box::new(|r: &crate::interpreter::runner::TestResult| {
            crate::interpreter::runner::print_test_line(r);
            flush_stdout();
        }) as crate::interpreter::runner::Progress
    });
    let (mut results, timed_out) = crate::interpreter::runner::run_specs_watched(specs, sim, crates, switches, timeout, json, progress);
    // the stopped test is reported as the timeout, not as an ordinary failure
    if let Some(t) = &timed_out {
        if results.last().is_some_and(|r| r.name == t.name && r.file == t.file && !r.passed) {
            results.pop();
        }
    }
    if json {
        let failed = results.iter().filter(|r| !r.passed).count();
        let tests: Vec<_> = results
            .iter()
            .map(|r| serde_json::json!({ "file": r.file.display().to_string(), "name": r.name, "passed": r.passed, "message": r.message }))
            .collect();
        let mut doc = serde_json::json!({
            "mode": "interpreted",
            "success": failed == 0 && timed_out.is_none() && skipped.is_none(),
            "skipped_files": discovery.errors.iter().map(|e| serde_json::json!({ "file": e.path.display().to_string(), "message": e.message })).collect::<Vec<_>>(),
            "passed": results.len() - failed,
            "failed": failed,
            "tests": tests,
        });
        if let Some(t) = &timed_out {
            // stdout stays one JSON document: the plain `TIMEOUT` line goes to stderr with the error
            doc["timed_out"] = t.json();
            eprintln!("{}", t.line);
            eprintln!("{}", t.error);
        }
        println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
        if timed_out.is_some() {
            report_skipped(&skipped);
            std::process::exit(crate::interpreter::test_watchdog::TIMEOUT_EXIT);
        }
        return finish(&skipped, if failed > 0 { 1 } else { 0 });
    }
    if let Some(t) = &timed_out {
        println!("{}", t.line);
    }
    let code = crate::interpreter::runner::summarize_tests(&results, timed_out.is_some());
    if let Some(t) = &timed_out {
        eprintln!("{}", t.error);
        report_skipped(&skipped);
        std::process::exit(crate::interpreter::test_watchdog::TIMEOUT_EXIT);
    }
    finish(&skipped, code)
}

/// Print `line` on stdout now.
fn say(line: String) {
    println!("{line}");
    flush_stdout();
}

fn flush_stdout() {
    use std::io::Write;
    // a closed stdout is the reader's choice; the run goes on
    let _ = std::io::stdout().flush();
}

fn distinct_files(specs: &[TestSpec]) -> usize {
    specs.iter().map(|s| &s.file).collect::<std::collections::HashSet<_>>().len()
}

/// Say that the run is incomplete when a file was skipped.
fn report_skipped(skipped: &Option<String>) {
    if skipped.is_some() {
        eprintln!("FAILED: the files above were skipped, so the run is incomplete");
    }
}

/// End the run: exit non-zero when a test failed (`code`) or a file was skipped, else return. A timeout exits
/// before this, with the watchdog's own status.
fn finish(skipped: &Option<String>, code: i32) -> Result<()> {
    report_skipped(skipped);
    if code != 0 || skipped.is_some() {
        std::process::exit(if code != 0 { code } else { 1 });
    }
    Ok(())
}
