//! Shared helpers: a cwd lock (the cache keys read the working directory), cached-vs-uncached comparison.

use std::path::Path;
use windjammer::check::{check_path, CheckOptions};
use windjammer::diagnostics::Report;

/// Run `f` with `dir` as the working directory (serialized: the working directory is process-wide).
pub fn in_dir<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
    windjammer::test_utils::in_dir(dir, f)
}

/// The directory the check caches key on for `target`: its project (the nearest ancestor with a `wj.toml`), else its
/// parent. Named in `CheckOptions::cwd`, so no test changes the process's working directory.
fn project_dir(target: &Path) -> std::path::PathBuf {
    let start = if target.is_dir() { target } else { target.parent().unwrap_or(target) };
    start.ancestors().find(|a| a.join("wj.toml").is_file()).unwrap_or(start).to_path_buf()
}

pub fn report(target: &Path, use_cache: bool) -> Report {
    check_path(target, &CheckOptions { use_cache, cwd: Some(project_dir(target)) }).expect("check runs").report
}

pub fn diags(r: &Report) -> String {
    serde_json::to_string_pretty(&r.diagnostics).unwrap()
}

/// Outcome of comparing one target: (whole-run cache hit on the repeat run, uncached report).
pub struct Compared {
    pub repeat_hit: bool,
    pub uncached: Report,
}

/// Cached (twice: the second run may be a whole-run hit) against uncached: identical diagnostics, identical
/// success, identical `wj run` gate decision. Panics with `context` on any difference.
pub fn compare(target: &Path, context: &str) -> Compared {
    let first = report(target, true);
    let second = report(target, true);
    let uncached = report(target, false);
    let want = diags(&uncached);
    assert_eq!(diags(&first), want, "cached (first) != uncached: {context}");
    assert_eq!(diags(&second), want, "cached (repeat) != uncached: {context}");
    assert_eq!(first.success, uncached.success, "{context}");
    assert_eq!(second.success, uncached.success, "{context}");
    // Rust-leakage lints (W####) never block a run (they print as warnings), whatever `lints` says: the gate blocks on
    // exactly the non-lint errors of the uncached check.
    for lints in [true, false] {
        let blocks = uncached.diagnostics.iter().any(|d| d.is_error() && !(d.code.len() == 5 && d.code.starts_with('W') && d.code[1..].bytes().all(|b| b.is_ascii_digit())));
        let gate = windjammer::cli::check::require_clean(target, lints, Default::default());
        assert_eq!(gate.is_ok(), !blocks, "run gate (lints={lints}) differs from uncached check: {context} / uncached errors: {:?} / gate: {:?}", uncached.diagnostics.iter().filter(|d| d.is_error()).map(|d| format!("{} {}", d.code, d.message)).collect::<Vec<_>>(), gate.as_ref().err().map(|_| "err"));
    }
    Compared { repeat_hit: second.summary.files_cached > 0, uncached }
}

pub fn write(root: &Path, files: &[(String, String)]) {
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

/// Deterministic xorshift generator (no dependency, reproducible failures).
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}
