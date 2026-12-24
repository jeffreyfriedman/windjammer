//! A test must not pass by skipping a file it named (`docs/design/interp-missing-named-read.md`).
//!
//! Under `wj test --interpret` each test keeps a [`ReadWatch`]: the files it asked about by name (`fs::exists`,
//! `fs::is_file`: a declared probe) and the files it tried to read that were not there. When the test would pass, a
//! missing read of a file the test never probed turns it into a failure naming the path and the working directory it
//! was resolved against. A read the test probed first, and a read under the test's own scratch or the system temp
//! directory (files the test makes itself), stay ordinary `Err` values. Nothing here guesses what the program does with
//! the `Err`: the test declares an optional file by asking about it.

use super::engine::Interpreter;
use super::error::{ErrorKind, RuntimeError};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

pub(crate) struct ReadWatch {
    /// directories the test makes its own files in: its scratch directory and the system temp directory
    own: Vec<PathBuf>,
    probed: HashSet<PathBuf>,
    /// `(path as the test wrote it, where it resolved, the working directory it was resolved against)`, in read order
    missing: Vec<(String, PathBuf, PathBuf)>,
}

/// `p` against `cwd`, with `.` and `..` folded away lexically (the file may not exist, so nothing is canonicalized).
fn resolve(cwd: &Path, p: &str) -> PathBuf {
    let joined = if Path::new(p).is_absolute() { PathBuf::from(p) } else { cwd.join(p) };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl ReadWatch {
    pub(crate) fn new(own: Vec<PathBuf>) -> Self {
        ReadWatch { own, probed: HashSet::new(), missing: Vec::new() }
    }

    pub(crate) fn probe(&mut self, cwd: &Path, named: &str) {
        self.probed.insert(resolve(cwd, named));
    }

    pub(crate) fn missing_read(&mut self, cwd: &Path, named: &str) {
        self.missing.push((named.to_string(), resolve(cwd, named), cwd.to_path_buf()));
    }

    /// The first missing read that is not the test's own scratch and was never probed.
    pub(crate) fn violation(&self) -> Option<String> {
        let (named, at, cwd) = self.missing.iter().find(|(_, at, _)| !self.own.iter().any(|d| at.starts_with(d)) && !self.probed.contains(at))?;
        Some(format!(
            "the test read a file that does not exist: `{named}`\n  = resolved against the working directory `{}` as `{}`\n  = help: a test must not pass by skipping a file it named: create the file, fix the path, or, if its absence is the case under test, ask `fs::exists(\"{named}\")` first",
            cwd.display(),
            at.display()
        ))
    }
}

impl Interpreter {
    /// Start watching this run's reads (tests only). `own` are the directories the test makes its own files in.
    pub(crate) fn watch_reads(&mut self, own: Vec<PathBuf>) {
        let own = own.into_iter().flat_map(|d| [std::fs::canonicalize(&d).unwrap_or_else(|_| d.clone()), d]).collect();
        self.read_watch = Some(Box::new(ReadWatch::new(own)));
    }

    /// `fs::exists` / `fs::is_file` of `named`: the test asked whether the file is there.
    pub(crate) fn note_probe(&mut self, named: &str) {
        if self.read_watch.is_some() {
            let cwd = self.current_dir_io().ok().map(|d| std::fs::canonicalize(&d).unwrap_or(d)).unwrap_or_default();
            if let Some(w) = self.read_watch.as_mut() {
                w.probe(&cwd, named);
            }
        }
    }

    /// A read of `named` failed with `e`.
    pub(crate) fn note_read_failed(&mut self, named: &str, e: &std::io::Error) {
        if e.kind() == std::io::ErrorKind::NotFound && self.read_watch.is_some() {
            let cwd = self.current_dir_io().ok().map(|d| std::fs::canonicalize(&d).unwrap_or(d)).unwrap_or_default();
            if let Some(w) = self.read_watch.as_mut() {
                w.missing_read(&cwd, named);
            }
        }
    }

    /// The failure a passing test turns into, if it skipped a file it named.
    pub(crate) fn missing_read_failure(&self) -> Option<RuntimeError> {
        self.read_watch.as_ref()?.violation().map(|m| RuntimeError::new(ErrorKind::Semantic, m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch() -> (ReadWatch, PathBuf) {
        (ReadWatch::new(vec![PathBuf::from("/tmp"), PathBuf::from("/scratch")]), PathBuf::from("/proj/scripts"))
    }

    #[test]
    fn a_missing_read_inside_the_project_is_a_violation_naming_path_and_cwd() {
        let (mut w, cwd) = watch();
        w.missing_read(&cwd, "../tests/fixtures/a.json");
        let m = w.violation().expect("a violation");
        assert!(m.contains("`../tests/fixtures/a.json`") && m.contains("`/proj/scripts`") && m.contains("`/proj/tests/fixtures/a.json`"), "{m}");
    }

    #[test]
    fn a_probed_path_is_optional_however_it_is_spelled() {
        let (mut w, cwd) = watch();
        w.probe(&cwd, "../tests/./fixtures/a.json");
        w.missing_read(&cwd, "../tests/fixtures/a.json");
        assert!(w.violation().is_none());
    }

    #[test]
    fn a_probe_of_another_file_does_not_excuse_this_one() {
        let (mut w, cwd) = watch();
        w.probe(&cwd, "b.json");
        w.missing_read(&cwd, "a.json");
        assert!(w.violation().is_some());
    }

    #[test]
    fn a_missing_read_in_the_tests_own_scratch_is_its_own_business() {
        let (mut w, cwd) = watch();
        w.missing_read(&cwd, "/tmp/wj-scratch-1/never-made.txt");
        w.missing_read(&cwd, "/scratch/never-made.txt");
        assert!(w.violation().is_none());
        w.missing_read(&cwd, "/tmpx/lookalike");
        assert!(w.violation().is_some(), "the prefix is by path component, not by text");
    }
}
