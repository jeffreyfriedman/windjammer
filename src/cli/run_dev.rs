//! `wj run`: interpret by default (instant start), fall back to the compiled path with a one-line notice
//! when the program uses a feature the interpreter does not run (ADR-0019). `--compiled`/`--release`
//! force the Rust path; `--interpret` forces the interpreter (no fallback).
//!
//! Project discovery (`wj.toml` upward, `--bin`, `cmd/<name>/main.wj`, `src/bin/<name>.wj`) is
//! `module_system::project`, shared with the interpreter's loader, so both paths run the same entry.

use crate::interpreter::runner::{self, RunOutcome};
use crate::module_system::project::{resolve_run_target, RunTarget};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Interpret; compiled fallback on a preflight-detected unsupported feature.
    Auto,
    /// Interpreter only (exit 2 on unsupported).
    Interpret,
    /// Transpile + cargo. `release` builds with optimizations.
    Compiled { release: bool },
}

#[derive(Clone)]
pub struct RunOptions {
    pub path: Option<PathBuf>,
    pub bin: Option<String>,
    pub args: Vec<String>,
    pub mode: Mode,
    pub target: String,
    /// Apply edits to the running program (ADR-0021); interpreter only.
    pub hot: bool,
    /// Interpreter knobs (scheduler seed, deterministic time, network policy).
    pub interp: runner::RunOptions,
    /// Called with the entry file before interpreting (the binary passes `wj build`'s lint report); the flag
    /// says the check gate will print error-level lints itself.
    pub lint: Option<fn(&Path, bool)>,
    /// Interpreted runs: lints (W####) are reported but do not stop the run; compile errors still do.
    pub no_lint: bool,
    /// Interpreted runs: start a bounded background compiled build of the same content (ADR-0033, `cli::speculate`).
    pub speculate: bool,
    /// Apply the machine-applicable fixes of `wj check` to the sources before running (`wj run --fix`).
    pub fix: bool,
    /// Diagnostic format and build progress (ADR-0037); decided by the CLI driver.
    pub output: super::run::Output,
}

/// Run once; returns the process exit status. A path of `-` reads the program from stdin (`wj run -`).
pub fn execute(opts: &RunOptions) -> i32 {
    let script = match super::eval::stdin_script(opts.path.as_deref()) {
        Ok(Some(file)) => file,
        Ok(None) => return execute_path(opts),
        Err(e) => {
            crate::neprintln!("error: cannot read the program from stdin: {e}");
            return 1;
        }
    };
    let code = execute_path(&RunOptions { path: Some(script.clone()), ..opts.clone() });
    super::eval::remove(&script);
    code
}

fn execute_path(opts: &RunOptions) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_default();
    let target = match resolve_run_target(opts.path.as_deref(), &cwd, opts.bin.as_deref()) {
        Ok(t) => t,
        Err(m) => {
            crate::neprintln!("error: {}", m);
            return 1;
        }
    };
    if opts.fix {
        match crate::cli::check::fix_in_place(&target.entry) {
            Ok(0) => {}
            Ok(n) => crate::neprintln!("wj run --fix: {n} edit(s) applied"),
            Err(e) => {
                crate::neprintln!("error: {e}");
                return 1;
            }
        }
    }
    let non_rust = !matches!(opts.target.to_lowercase().as_str(), "rust");
    crate::debug_env::phase("target");
    if let (Some(lint), false, false) = (opts.lint, non_rust, matches!(opts.mode, Mode::Compiled { .. })) {
        lint(&target.entry, !opts.no_lint);
    }
    crate::debug_env::phase("lint");
    match opts.mode {
        Mode::Compiled { release } => run_compiled(&target, &opts.args, &opts.target, release, opts.output),
        _ if non_rust => run_compiled(&target, &opts.args, &opts.target, false, opts.output),
        Mode::Interpret | Mode::Auto => {
            // The interpreter must not be more permissive than the compiler: same front end as `wj check`.
            if let Err(e) = crate::cli::check::require_clean(&target.entry, !opts.no_lint, opts.output.format) {
                crate::neprintln!("Error: {e}");
                return 1;
            }
            crate::debug_env::phase("check");
            crate::cli::check::share_run_facts();
            let auto = opts.mode == Mode::Auto;
            let host = match host_bridge(&target) {
                Ok(h) => h,
                Err(m) if auto => {
                    crate::neprintln!("wj: running compiled (cargo): {}; use `wj run --compiled` to skip this check", m);
                    return run_compiled(&target, &opts.args, &opts.target, false, opts.output);
                }
                Err(m) => {
                    crate::neprintln!("error: unsupported in the interpreter: {}", m);
                    return 2;
                }
            };
            let crates = match crate_host(&target) {
                Ok(c) => c,
                Err(m) if auto => {
                    crate::neprintln!("wj: running compiled (cargo): {}; use `wj run --compiled` to skip this check", m);
                    return run_compiled(&target, &opts.args, &opts.target, false, opts.output);
                }
                Err(m) => {
                    crate::neprintln!("error: unsupported in the interpreter: {}", m);
                    return 2;
                }
            };
            if opts.speculate {
                if let Ok(input) = build_input(&target) {
                    let _ = super::speculate::start(&input);
                }
            }
            let mut interp = opts.interp.clone();
            interp.durable_sites = crate::check::durable_sites::discover(&target.entry).unwrap_or_default();
            crate::debug_env::phase("durable-sites");
            let eo = runner::EntryOptions { fallback: auto, host, crates, hot: opts.hot, run: interp };
            match runner::run_entry(&target.entry, opts.args.clone(), eo) {
                RunOutcome::Exited(c) => {
                    // the compiled build of exactly this content already failed: say so after the program's
                    // output (stderr; stdout stays the program's), ADR-0033
                    if let Some(note) = crate::cli::verdict::lookup(&target.entry).as_ref().and_then(crate::cli::verdict::footer) {
                        crate::neprintln!("{note}");
                    }
                    c
                }
                RunOutcome::NeedsCompiled(e) => {
                    crate::neprintln!("{}", fallback_notice(&e));
                    run_compiled(&target, &opts.args, &opts.target, false, opts.output)
                }
            }
        }
    }
}

/// Build (or reuse) the host bridge when the program declares `extern fn`s and the project has Rust
/// sources for them (ADR-0020). `Err` names the item that cannot be bridged.
fn host_bridge(t: &RunTarget) -> Result<Option<(PathBuf, Vec<crate::interpreter::host_bridge::ExternSig>)>, String> {
    let Some(root) = t.project_root.clone() else { return Ok(None) };
    let rust = super::host_build::rust_sources(&root, &t.source_root);
    if rust.is_empty() {
        return Ok(None);
    }
    let files = crate::interpreter::loader::program_files(&t.entry, None).map_err(|e| e.message)?;
    if !files.iter().any(|f| std::fs::read_to_string(&f.file).is_ok_and(|s| s.contains("extern"))) {
        return Ok(None);
    }
    let programs: Vec<&crate::parser::Program<'_>> = files.iter().map(|f| f.program).collect();
    let sigs = crate::interpreter::host_bridge::extern_signatures(&programs)?;
    // an `extern fn` the C library serves, and no project Rust exports the symbol, needs no bridge (and no cargo)
    let exported = super::host_build::exported_symbols(&root, &rust);
    let needs_bridge = |s: &crate::interpreter::host_bridge::ExternSig| {
        // `WJ_MUTANT=extern-libc-filter` switches the filter off so the suite can show its gate notices (every build:
        // the switch only forces the bridge, the safe path)
        if std::env::var("WJ_MUTANT").is_ok_and(|m| m.split('+').any(|p| p == "extern-libc-filter"))
        {
            return true;
        }
        let libc_only = crate::interpreter::c_library::callable(s)
            && exported.as_ref().is_some_and(|e| !e.contains(&s.name));
        !libc_only
    };
    let sigs: Vec<_> = sigs.into_iter().filter(needs_bridge).collect();
    if sigs.is_empty() {
        return Ok(None);
    }
    let lib = super::host_build::ensure(&root, &rust, &sigs, &mut |m| crate::neprintln!("{}", m))?;
    Ok(Some((lib, sigs)))
}

/// Build (or reuse) the crate host when the program names a Rust crate dependency that has a signature
/// surface (ADR-0031). `Err` is a failed host build.
fn crate_host(t: &RunTarget) -> Result<Option<crate::interpreter::crate_host::CrateHost>, String> {
    let Some(root) = t.project_root.clone() else { return Ok(None) };
    let files = crate::interpreter::loader::program_files(&t.entry, None).map_err(|e| e.message)?;
    let texts: Vec<String> = files.iter().filter_map(|f| std::fs::read_to_string(&f.file).ok()).collect();
    let p = super::crate_host_build::ensure(&root, &texts, &mut |m| crate::neprintln!("{}", m))?;
    Ok(p.map(super::crate_host_build::Prepared::into_host))
}

/// The one-line notice printed (to stderr) when `wj run` switches to the compiled path.
pub fn fallback_notice(e: &crate::interpreter::RuntimeError) -> String {
    let at = e.span.as_ref().map(|s| format!(" ({})", s)).unwrap_or_default();
    format!("wj: running compiled (cargo): {}{}; use `wj run --compiled` to skip this check", e.message, at)
}

/// What to hand the compiler for a run target: the source root when the entry is its crate root
/// (`main.wj`), the file itself for a loose script.
pub(crate) fn build_input(t: &RunTarget) -> Result<PathBuf, String> {
    let is_main = t.entry.file_name().is_some_and(|n| n == "main.wj");
    let parent = t.entry.parent().map(Path::to_path_buf).unwrap_or_default();
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    if is_main && canon(&parent) == canon(&t.source_root) {
        return Ok(t.source_root.clone());
    }
    if t.project_root.is_some() && canon(&parent) != canon(&t.source_root) {
        return Err(format!(
            "compiled runs of `{}` are not supported yet: a compiled binary needs its own directory with a main.wj (e.g. cmd/<name>/main.wj); `wj run --interpret` runs it",
            t.entry.display()
        ));
    }
    Ok(t.entry.clone())
}

fn run_compiled(t: &RunTarget, args: &[String], target: &str, release: bool, out: super::run::Output) -> i32 {
    let input = match build_input(t) {
        Ok(p) => p,
        Err(m) => {
            crate::neprintln!("error: {}", m);
            return 1;
        }
    };
    match super::run::execute_status(&input, args, target, release, out) {
        Ok(code) => code,
        Err(e) => {
            crate::neprintln!("error: {:#}", e);
            1
        }
    }
}
