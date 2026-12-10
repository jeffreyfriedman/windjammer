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
/// when its name or display path contains the filter). Each test's project is the nearest `wj.toml` at or above its
/// file (`layout_detect::manifest_root_of`, as the compiled harness marks it); a file under no manifest uses
/// `fallback_dir`, the layout root of the path given to `wj test`.
pub(crate) fn specs_for(discovery: &Discovery, filter: Option<&str>, fallback_dir: &Path) -> Vec<TestSpec> {
    let mut projects: std::collections::HashMap<std::path::PathBuf, std::path::PathBuf> = std::collections::HashMap::new();
    let mut sites: std::collections::HashMap<std::path::PathBuf, Vec<(std::path::PathBuf, usize, usize)>> = std::collections::HashMap::new();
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
            project_dir: projects
                .entry(t.file.clone())
                .or_insert_with(|| super::layout_detect::manifest_root_of(&t.file).unwrap_or_else(|| fallback_dir.to_path_buf()))
                .clone(),
            durable_sites: sites.entry(t.file.clone()).or_insert_with(|| crate::check::durable_sites::discover(&t.file).unwrap_or_default()).clone(),
        })
        .collect()
}

/// Every test under `dir` as interpreter specs (the discovery `wj test --interpret` runs).
pub fn discover_specs(dir: &Path) -> Result<Vec<TestSpec>> {
    let fallback_dir = super::layout_detect::find_project_root(dir)?;
    Ok(specs_for(&test_discovery::discover(dir)?, None, &fallback_dir))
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
    if !discovery.errors.is_empty() {
        anyhow::bail!("{}", discovery.error_summary());
    }
    if list {
        super::print_listing(&discovery, json);
        return Ok(());
    }
    if discovery.test_count() == 0 {
        return super::report_no_tests(test_dir, allow_empty, json);
    }
    // a test's project is its own nearest manifest; the path given to `wj test` decides only for files under none
    // (`layout_detect::find_project_root`, like the compiled run)
    let fallback_dir = super::layout_detect::find_project_root(test_dir)?;
    let specs = specs_for(&discovery, filter, &fallback_dir);
    if specs.is_empty() {
        let f = filter.unwrap_or_default();
        if allow_empty {
            println!("No tests match filter {f:?} (--allow-empty).");
            return Ok(());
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
            "success": failed == 0,
            "passed": results.len() - failed,
            "failed": failed,
            "tests": tests,
        });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
        if failed > 0 {
            std::process::exit(1);
        }
        return Ok(());
    }
    let code = report_tests(&results);
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}
