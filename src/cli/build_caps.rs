// Compile-time capability enforcement for `wj build` (ADR-0021 stage E2).
//
// With a `[capabilities]` table (or a `.wj-capabilities.lock`) in wj.toml the build fails on the same findings
// `wj check` reports (WJ0040-WJ0044), and a compiled program carries a run-time guard (the installed grant) only
// when some sink call cannot be proven inside the grant here. Zero guards otherwise.

use crate::check::effects::analyze_project;
use crate::check::{self, CheckOptions, Program};
use crate::diagnostics::render;
use crate::ir::effect_facts::install::{compiled_dependency_gaps, needs_runtime_guards, render_install, render_install_go, render_install_js};
use crate::ir::effect_facts::Grant;
use anyhow::{bail, Result};
use std::path::Path;

const EFFECT_CODES: [&str; 5] = ["WJ0040", "WJ0041", "WJ0042", "WJ0043", "WJ0044"];

/// Which backend the install statement is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Rust,
    JavaScript,
    Go,
}

/// Check the effects of `program`, the program at `path`. Returns the grant the generated `main` must install, when it
/// needs one ([`install_statement`]).
pub fn prepare(program: &Program, path: &Path, library: bool) -> Result<Option<Grant>> {
    // not a checkable project: the build reports why
    let Ok(inputs) = program.app_inputs() else {
        return Ok(None);
    };
    let a = analyze_project(path, inputs, false);
    let durable = crate::ir::effect_facts::durable::analyze(&a.resolved, &a.facts);
    if !durable.compiled_blockers.is_empty() {
        // Compiled builds journal free functions over numbers, bool, char, string, lists, options, results and tuples of those
        // (ADR-0021 E4b). Anything else would fail in rustc with a message about a trait; say what and why here.
        bail!(
            "a compiled build cannot journal yet: {}\n  = help: run it with `wj run --interpret`, or keep the durable function and its steps to the types listed in ADR-0021 (E4b)",
            durable.compiled_blockers.join("; ")
        );
    }
    let uses_mcp = a.facts.fns.values().any(|f| f.effects.keys().any(|e| e.kind.name().starts_with("mcp.")));
    if uses_mcp {
        bail!("`std::mcp` (code mode) runs only in the interpreter in this release: compiled backends have no MCP bridge\n  = help: run it with `wj run --interpret --bind NAME=ENDPOINT`");
    }
    if a.grants.app.is_none() && !a.grants.enforce_deps {
        return Ok(None); // no [capabilities], no lock file: nothing to enforce
    }
    let checked = check::check_program(program, &CheckOptions::default());
    let source_of = |f: &str| checked.sources.get(f).cloned();
    let mut errors = 0;
    for d in checked.report.diagnostics.iter().filter(|d| d.is_error() && EFFECT_CODES.contains(&d.code.as_str())) {
        crate::neprintln!("{}", render::render(d, &source_of));
        errors += 1;
    }
    for (pkg, kind) in compiled_dependency_gaps(&a.resolved, &a.facts, &a.grants, &a.dep_names) {
        crate::neprintln!(
            "error[WJ0041]: dependency `{pkg}` uses a computed `{kind}` resource, and a compiled program enforces one grant at run time\n  = help: give [capabilities.dependencies.{pkg}] the same `{kind}` entries as [capabilities], or pass the dependency a capability value (`std::cap`)"
        );
        errors += 1;
    }
    if errors > 0 {
        bail!("{errors} capability error(s): the build stops before generating code");
    }
    if library {
        return Ok(None);
    }
    let guarded = needs_runtime_guards(&a.resolved, &a.facts, &a.grants, &a.dep_names);
    Ok(a.grants.app.filter(|_| guarded))
}

/// The `caps::install` statement that installs `grant` at the start of the generated `main`.
pub fn install_statement(grant: &Grant, flavor: Flavor) -> String {
    // relative patterns anchor at the program's working directory at run time, like the paths it opens
    let root = Path::new(".");
    match flavor {
        Flavor::Rust => render_install(grant, root),
        Flavor::JavaScript => render_install_js(grant, root),
        Flavor::Go => render_install_go(grant, root),
    }
}
