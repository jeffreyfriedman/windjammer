//! `wj check`: the front end of the compiler as a standalone, rustc-free checker.
//! See `MODULE.md` and `docs/DIAGNOSTICS.md`.

mod ambient;
pub mod build_gates;
mod cache;
mod dep_imports;
mod dep_sources;
pub mod durable_sites;
pub mod effects;
pub mod files;
pub mod scope;
mod file_cache;
mod fix;
pub(crate) mod front;
mod test_api;
pub use test_api::{compiler_identity_of, uninstall_shared_cache};
mod borrow_moves;
pub mod moves;
mod placement;
pub mod locate;
pub mod local_mut;
mod project;
mod rust_calls;
mod rust_surface_health;
mod for_iterable;
mod internal_std;
mod match_variants;
pub mod run_cache;
pub mod shared_cache;
mod std_calls;
pub mod taint;
mod loop_mutation;
mod tasks;
mod semantic;
pub mod watch;
pub mod widths;

use crate::diagnostics::{Diagnostic, Report};
use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub use fix::{apply_fixes, FixOutcome};

#[derive(Debug, Clone)]
pub struct CheckOptions {
    pub use_cache: bool,
    /// The working directory the caches key on (`None`: the process's). A test that checks many projects in one
    /// process names each project's directory here instead of changing the process's.
    pub cwd: Option<PathBuf>,
}

impl CheckOptions {
    pub fn new(use_cache: bool) -> Self {
        Self { use_cache, cwd: None }
    }
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self::new(true)
    }
}

pub struct Checked {
    pub report: Report,
    /// What the directory walk left out (generated and ignored directories).
    pub scope: scope::Scope,
    /// Source text of every checked file, for rendering excerpts.
    pub sources: HashMap<String, String>,
}

/// Check a `.wj` file or a project directory. No cargo, no rustc, no generated code.
pub fn check_path(path: &Path, opts: &CheckOptions) -> Result<Checked> {
    check_path_with(path, opts, false)
}

/// As `check_path`; `no_ignore` also reads generated and git-ignored directories (`wj check --no-ignore`).
pub fn check_path_with(path: &Path, opts: &CheckOptions, no_ignore: bool) -> Result<Checked> {
    let start = Instant::now();
    crate::debug_env::phase("check-inputs-start");
    let (sources, keyed, scope) = inputs(path, no_ignore)?;
    crate::debug_env::phase("check-inputs");
    let fp = cache::fingerprint(&cache::relative_inputs(path, &keyed));
    let cached = if opts.use_cache { cache::load(path, &fp, opts.cwd.as_deref()) } else { None };
    let was_cached = cached.is_some();
    let diagnostics = match cached {
        Some(d) => d,
        None => {
            let r = run_with(path, &sources, opts.use_cache, opts.cwd.as_deref());
            if opts.use_cache {
                cache::store(path, &fp, r.use_depth, r.ambient.as_deref(), &r.diagnostics);
            }
            r.diagnostics
        }
    };
    let mut report = Report::new("check", diagnostics);
    report.summary.files_checked = sources.len();
    report.summary.files_cached = if was_cached { sources.len() } else { 0 };
    report.summary.elapsed_ms = start.elapsed().as_millis() as u64;
    Ok(Checked {
        report,
        scope,
        sources: sources.into_iter().collect(),
    })
}

/// The program at `path`: its `.wj` sources, and every input of a check of it (sources, the manifest, the lock
/// file, dependency sources, Rust crate surfaces), as (path, text) pairs.
fn inputs(path: &Path, no_ignore: bool) -> Result<(Vec<(String, String)>, Vec<(String, String)>, scope::Scope)> {
    let (paths, scope) = files::collect_scoped(path, no_ignore)?;
    let mut sources: Vec<(String, String)> = Vec::with_capacity(paths.len());
    for p in &paths {
        sources.push((p.display().to_string(), std::fs::read_to_string(p)?));
    }
    // inputs that change what the effect pass reports: the manifest, the lock file and dependency sources, Rust crate surfaces (ADR-0026); every file the internal-module check reads
    let mut keyed = sources.clone();
    if let Some(manifest) = effects::manifest_path(path) {
        let dir = manifest.parent().unwrap_or(path).to_path_buf();
        for extra in [
            manifest.clone(),
            dir.join(crate::ir::effect_facts::lock::LOCK_FILE),
        ]
        .into_iter()
        .chain(dep_sources::input_paths(&dir))
        .chain(crate::package::rust_surface::surface_files(&dir))
        .chain(internal_std::other_inputs(&dir))
        {
            if let Ok(t) = std::fs::read_to_string(&extra) {
                keyed.push((extra.display().to_string(), t));
            }
        }
    }
    Ok((sources, keyed, scope))
}

/// Every input of the program at `path` (see `inputs`) with canonical paths, so that two spellings of one
/// program (`main.wj`, `./main.wj`, an absolute path) give the same list. Used to key compiled verdicts.
pub fn program_inputs(path: &Path) -> Result<Vec<(String, String)>> {
    let (_, keyed, _) = inputs(path, false)?;
    let canon = |f: String| std::fs::canonicalize(&f).map(|p| p.display().to_string()).unwrap_or(f);
    let mut out: Vec<(String, String)> = keyed.into_iter().map(|(f, t)| (canon(f), t)).collect();
    out.sort();
    Ok(out)
}

/// Identity of this compiler build (version, executable path, size and modification time), the same one the
/// check caches use.
pub fn compiler_identity() -> String {
    cache::identity()
}

/// The source files of one program, read once for every check of it.
pub struct Program {
    root: std::path::PathBuf,
    sources: Vec<(String, String)>,
}

impl Program {
    /// The program at `path` (a file or a project directory).
    pub fn at(path: &Path) -> Result<Self> {
        Self::of(path, &files::collect(path)?)
    }

    /// The program of the files `paths`, checked at `root`.
    pub fn of(root: &Path, paths: &[std::path::PathBuf]) -> Result<Self> {
        let sources = paths.iter().map(|p| Ok((p.display().to_string(), std::fs::read_to_string(p)?))).collect::<Result<_>>()?;
        Ok(Self { root: root.to_path_buf(), sources })
    }

    fn checked(&self, found: Vec<Diagnostic>) -> Checked {
        Checked { report: Report::new("check", found), scope: Default::default(), sources: self.sources.iter().cloned().collect() }
    }
}

/// The parsed files of `sources`; files that do not parse are left out.
fn parse_all(sources: &[(String, String)]) -> Vec<front::Parsed> {
    let mut sink = Vec::new();
    sources.iter().filter_map(|(f, t)| front::parse(f, t, &mut sink)).collect()
}

/// `f` with the panic message silenced (a check that panics on a file reports nothing for it).
fn silent<T>(f: impl FnOnce() -> T) -> T {
    crate::quiet_panics::quietly(f)
}

/// ADR-0026: errors in calls into Rust crates that have a signature surface (and in the surfaces themselves),
/// what a build stops on before generating code. Cheap when the project has no surface (no file is parsed).
fn rust_crate_calls(program: &Program) -> Result<Checked> {
    let crates = effects::manifest_path(&program.root)
        .and_then(|m| m.parent().map(crate::package::rust_surface::load))
        .unwrap_or_default();
    let mut out = Vec::new();
    if !crates.surfaces.is_empty() {
        let parsed = parse_all(&program.sources);
        let refs: Vec<&front::Parsed> = parsed.iter().collect();
        // the index `wj check` builds: shaders are not part of it
        let code: Vec<&front::Parsed> = refs.iter().copied().filter(|p| !project::is_shader(p)).collect();
        let idx = project::semantic_index(&program.root, &code);
        rust_calls::run(&crates, &idx, &refs, &mut out);
    }
    let mut checked = program.checked(finish(out));
    checked.sources.extend(crates.surfaces.iter().map(|s| (s.path.display().to_string(), s.text.clone())));
    Ok(checked)
}

/// ADR-0002: the `WJ0051` diagnostics (local bindings changed without `mut`) of the program at `path`, exactly as
/// `wj check` reports them; `wj fix` reads these. No cache, no other check.
pub fn local_mutability(path: &Path) -> Result<Checked> {
    Ok(mutability(&Program::at(path)?))
}

/// The mutation diagnostics (WJ0051, WJ0203, WJ0208) of `program`, exactly as `wj check` reports them.
fn mutability(program: &Program) -> Checked {
    program.checked(local_mutability_at(&program.sources, Some(&program.root)))
}

/// The `WJ0006` diagnostics for bare `use` of a module that does not exist (`use state_model` with no such module
/// beside the file or in the project, in the standard library or in `wj.toml`), of `use std::<name>` std does not have,
/// and of an internal std module named by the program or a dependency (`internal_std`), exactly as `wj check` reports them.
fn missing_modules(program: &Program) -> Checked {
    program.checked(silent(|| finish(project::module_imports_only(&program.root, &parse_all(&program.sources)))))
}

/// The refusals of `internal_std` (`WJ0006`): an internal std module (`std::caps`) named by the program or a dependency,
/// and `use std::<name>` std does not have (`stdlib_surface::std_modules::exists`) in the program's own files; and with
/// `paths`, those of `std_calls::refusals` for a `std::` path, call or import naming something std does not declare. Exactly as `wj check`
/// reports them. `wj run --compiled` runs both before it generates code; `wj build` runs the path part (the module part
/// is in `missing_modules`).
fn std_names(program: &Program, modules: bool, paths: bool) -> Checked {
    program.checked(silent(|| {
        let parsed = parse_all(&program.sources);
        let refs: Vec<&front::Parsed> = parsed.iter().filter(|p| !project::is_shader(p)).collect();
        let mut out = Vec::new();
        if modules {
            internal_std::run(&program.root, &refs, true, &mut out);
        }
        if paths {
            // a path std does not declare would lower to Rust's own `std`, past the effect analysis and the grant
            // (`WJ0006`, and `WJ0002` for a function a module of the function table does not have: `std::fs::hard_link`)
            std_calls::refusals(&program.root, &refs, &mut out);
            std_calls::dependency_refusals(&program.root, &mut out);
        }
        finish(out)
    }))
}

/// The `WJ0210` diagnostics (a `for` loop over a value that is not iterable), exactly as `wj check` reports them.
fn for_iterable(program: &Program) -> Checked {
    program.checked(silent(|| finish(project::for_iterable_only(&program.root, &parse_all(&program.sources)))))
}

/// The `WJ0035` diagnostics (an iterator used as a list), exactly as `wj check` reports them.
fn iterator_as_list(program: &Program) -> Checked {
    program.checked(silent(|| finish(project::iterator_as_list_only(&program.root, &parse_all(&program.sources)))))
}

/// The resolver-backed diagnostics a build stops on before generating code, exactly as `wj check` reports them:
/// `WJ0013` (a call with the wrong number of arguments), `WJ0019` (a private item called, imported or
/// re-exported outside its module) and `WJ0194` (a name the program reaches through an implicit module re-export).
fn resolver_errors(program: &Program) -> Checked {
    let parsed = parse_all(&program.sources);
    let refs: Vec<&front::Parsed> = parsed.iter().filter(|p| !project::is_shader(p)).collect();
    let by_file: HashMap<String, &front::Parsed> = refs.iter().map(|p| (p.file.clone(), *p)).collect();
    let mut found = Vec::new();
    project::resolve_phase(&program.root, &refs, &by_file, &mut found);
    // WJ0223 and the extension rule's WJ0015 (`project::extension_call_diagnostics`): one rule for both engines
    found.retain(|d| {
        matches!(
            d.code.as_str(),
            "WJ0013" | "WJ0019" | "WJ0194" | "WJ0223" | "WJ0015"
        )
    });
    program.checked(finish(found))
}

/// The `WJ0194` diagnostics (a name used through a module that does not re-export it, ADR-0040) of the program at
/// `path`, with their `pub use` fixes: the input of `wj fix`.
pub fn implicit_reexports(path: &Path) -> Result<Checked> {
    let (sources, _, _) = inputs(path, false)?;
    let mut found = silent(|| {
        let mut sink = Vec::new();
        let parsed: Vec<front::Parsed> = sources.iter().filter_map(|(f, t)| front::parse(f, t, &mut sink)).collect();
        let refs: Vec<&front::Parsed> = parsed.iter().filter(|p| !project::is_shader(p)).collect();
        let by_file: HashMap<String, &front::Parsed> = refs.iter().map(|p| (p.file.clone(), *p)).collect();
        let mut found = Vec::new();
        project::resolve_phase(path, &refs, &by_file, &mut found);
        found
    });
    found.retain(|d| d.code == "WJ0194");
    Ok(Checked { report: Report::new("check", finish(found)), scope: Default::default(), sources: sources.into_iter().collect() })
}

/// How this run shares its analysis (`program_analysis`): `WJ_NO_SHARED_ANALYSIS=1` makes every consumer compute for itself
/// (the differential oracle, output must not change), `WJ_VERIFY_SHARED_ANALYSIS=1` recomputes every reuse and asserts
/// equality. Neither changes what is reported, so neither is part of any cache key.
pub(crate) fn analysis_mode() -> crate::program_analysis::Mode {
    use crate::program_analysis::Mode;
    if crate::debug_env::truthy("WJ_NO_SHARED_ANALYSIS") {
        Mode::Off
    } else if crate::debug_env::truthy("WJ_VERIFY_SHARED_ANALYSIS") {
        Mode::Verify
    } else {
        Mode::Shared
    }
}

/// `local_mutability` over in-memory sources (one program); files that do not parse are left out.
pub fn local_mutability_sources(sources: &[(String, String)]) -> Vec<Diagnostic> {
    local_mutability_at(sources, None)
}

/// `local_mutability_sources` for the program at `root` (its `wj.toml` names the dependencies whose traits count).
fn local_mutability_at(sources: &[(String, String)], root: Option<&Path>) -> Vec<Diagnostic> {
    let found = silent(|| {
        let mut sink = Vec::new();
        let parsed: Vec<front::Parsed> = sources.iter().filter_map(|(f, t)| front::parse(f, t, &mut sink)).collect();
        let refs: Vec<&front::Parsed> = parsed.iter().filter(|p| !project::is_shader(p)).collect();
        let tables = std::sync::Arc::new(crate::ir::stdlib_tables::StdlibTables::load_or_compute());
        local_mut::run(&refs, tables, &crate::program_analysis::ProgramAnalysis::new(analysis_mode()), root)
    });
    finish(found)
}

/// ADR-0009: the `WJ0173` diagnostics (untrusted data reaching a command, a file path or SQL text), exactly as `wj check`
/// reports them.
fn taint_findings(program: &Program) -> Checked {
    program.checked(taint_findings_sources(&program.root, &program.sources))
}

/// `taint_findings` over in-memory sources; files that do not parse are left out.
pub fn taint_findings_sources(root: &Path, sources: &[(String, String)]) -> Vec<Diagnostic> {
    let found = silent(|| {
        let mut sink = Vec::new();
        let parsed: Vec<front::Parsed> = sources.iter().filter_map(|(f, t)| front::parse(f, t, &mut sink)).collect();
        let refs: Vec<&front::Parsed> = parsed.iter().filter(|p| !project::is_shader(p)).collect();
        let by_file: HashMap<String, &front::Parsed> = refs.iter().map(|p| (p.file.clone(), *p)).collect();
        let mut found = Vec::new();
        taint::run(root, &refs, &by_file, &mut found);
        found
    });
    finish(found)
}

/// ADR-0004 migration (`wj fix`): the WJ0191 (removed `thread { }` / `<-`) and WJ0190 (un-waited task) diagnostics
/// of one file, from the front end alone.
pub fn concurrency_diagnostics(file: &str, text: &str) -> Vec<crate::diagnostics::Diagnostic> {
    let mut out = Vec::new();
    if let Some(p) = front::parse(file, text, &mut out) {
        let ix = crate::diagnostics::SourceIndex::new(file, text);
        tasks::unwaited(&p, &ix, &mut out);
    }
    out.retain(|d| d.code == crate::analyzer::task_structure::CODE || d.code == crate::parser::task_prefix::REMOVED_FORM_CODE);
    out
}

/// Check in-memory sources (used by tests and the LSP).
pub fn check_sources(root: &Path, sources: &[(String, String)]) -> Vec<Diagnostic> {
    run(root, sources)
}

fn run(root: &Path, sources: &[(String, String)]) -> Vec<Diagnostic> {
    run_with(root, sources, false, None).diagnostics
}

struct RunOutput {
    diagnostics: Vec<Diagnostic>,
    use_depth: ambient::UseScope,
    /// Digest of the non-source inputs, taken before the checks ran; `None` when not caching.
    ambient: Option<String>,
}

fn run_with(root: &Path, sources: &[(String, String)], use_cache: bool, cwd: Option<&Path>) -> RunOutput {
    let mut out = Vec::new();
    let mut parsed = Vec::new();
    for (file, text) in sources {
        if let Some(p) = front::parse(file, text, &mut out) {
            front::file_checks(&p, &mut out);
            parsed.push(p);
        }
    }
    crate::debug_env::phase("check-parse");
    let use_depth = ambient::use_depth(parsed.iter().map(|p| &p.program));
    let ambient = if use_cache { ambient::fingerprint(&use_depth, cwd) } else { None };
    let mut memo = ambient.as_deref().map(|a| file_cache::FileMemo::open(root, a));
    project::run(root, &parsed, &mut out, memo.as_mut());
    if let Some(mut m) = memo {
        m.retain(&parsed.iter().map(|p| p.file.as_str()).collect());
        m.save();
    }
    RunOutput { diagnostics: finish(out), use_depth, ambient }
}

/// Deterministic order, duplicates removed.
fn finish(mut out: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let key = |d: &Diagnostic| {
        d.primary_span
            .as_ref()
            .map(|s| (s.file.clone(), s.byte_start, s.byte_end))
            .unwrap_or_default()
    };
    // Without a span the message is the only thing that tells two diagnostics of one code apart, so it orders them (equal
    // ones become adjacent) and keeps them apart; with a span, one code at one place is one finding.
    out.sort_by(|a, b| {
        key(a).cmp(&key(b)).then_with(|| a.code.cmp(&b.code)).then_with(|| {
            if a.primary_span.is_none() && b.primary_span.is_none() {
                a.message.cmp(&b.message)
            } else {
                std::cmp::Ordering::Equal
            }
        })
    });
    out.dedup_by(|a, b| a.code == b.code && key(a) == key(b) && (a.primary_span.is_some() || a.message == b.message));
    out
}

#[cfg(test)]
mod finish_tests {
    use super::*;
    use crate::diagnostics::Span;

    fn span(file: &str, start: usize) -> Span {
        Span { file: file.to_string(), byte_start: start, byte_end: start + 1, line_start: 1, col_start: 1 + start, line_end: 1, col_end: 2 + start, label: None }
    }

    #[test]
    fn the_same_code_at_the_same_span_is_one_finding_whatever_the_wording() {
        let out = finish(vec![
            Diagnostic::error("WJ0006", "first wording").at(span("a.wj", 0)),
            Diagnostic::error("WJ0006", "second wording").at(span("a.wj", 0)),
        ]);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn spanless_diagnostics_of_one_code_with_different_messages_are_kept() {
        let out = finish(vec![Diagnostic::error("WJ0006", "no module `a`"), Diagnostic::error("WJ0006", "no module `b`")]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn exact_duplicates_that_are_not_adjacent_are_merged() {
        let out = finish(vec![
            Diagnostic::error("WJ0006", "no module `a`"),
            Diagnostic::error("WJ0006", "no module `b`"),
            Diagnostic::error("WJ0006", "no module `a`"),
            Diagnostic::error("WJ0006", "no module `b`"),
        ]);
        assert_eq!(out.len(), 2);
    }
}
