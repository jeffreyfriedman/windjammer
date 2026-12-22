//! Size ratchet for the split call-site and function-setup codegen modules (t-45830c).
//!
//! `src/codegen/rust/function_generation_prepare.rs` (12,663 lines) and `src/codegen/rust/ir_call_site.rs` (10,377 lines)
//! were split into one module per concern under the directories in `DIRS`. Every `.rs` file there must stay at or
//! below `CEILING` lines, so neither directory grows back into a monolith. A file whose single function is already
//! larger than the ceiling is listed in `EXCEPTIONS` with its current size: that cap may only fall, and it must equal
//! the file's size (lower it in the same change that shrinks the file). The old single-file paths may not return.

use std::path::{Path, PathBuf};

/// Directories produced by the split; every `.rs` file below them is measured.
const DIRS: &[&str] = &[
    "src/codegen/rust/function_generation_prepare",
    "src/codegen/rust/ir_call_site",
];

/// Largest number of lines any file in `DIRS` may have.
const CEILING: usize = 1_500;

/// Files above `CEILING` because one function alone exceeds it; the number is the file's size and may only fall.
const EXCEPTIONS: &[(&str, usize)] =
    &[("src/codegen/rust/ir_call_site/call_site_coercion.rs", 3_775)];

/// The monoliths the split replaced.
const RETIRED: &[&str] = &[
    "src/codegen/rust/function_generation_prepare.rs",
    "src/codegen/rust/ir_call_site.rs",
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .flatten()
    {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

/// (repository-relative path with `/` separators, line count) of every file in `DIRS`.
fn measured() -> Vec<(String, usize)> {
    let root = root();
    let mut out = Vec::new();
    for dir in DIRS {
        let mut files = Vec::new();
        rust_files(&root.join(dir), &mut files);
        for f in files {
            let rel = f
                .strip_prefix(&root)
                .unwrap()
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let lines = std::fs::read_to_string(&f)
                .unwrap_or_else(|e| panic!("read {rel}: {e}"))
                .lines()
                .count();
            out.push((rel, lines));
        }
    }
    out.sort();
    out
}

/// Every violation of the ceiling, the exception caps and their tightness.
fn violations(
    files: &[(String, usize)],
    ceiling: usize,
    exceptions: &[(&str, usize)],
) -> Vec<String> {
    let mut out = Vec::new();
    for (rel, lines) in files {
        match exceptions.iter().find(|(p, _)| p == rel) {
            Some((_, cap)) if lines > cap => out.push(format!(
                "{rel}: {lines} lines, above its exception cap of {cap}"
            )),
            Some((_, cap)) if lines < cap => out.push(format!(
                "{rel}: {lines} lines, below its exception cap of {cap}: lower the cap to {lines}"
            )),
            Some(_) => {}
            None if *lines > ceiling => out.push(format!(
                "{rel}: {lines} lines, above the {ceiling}-line ceiling: split it by concern"
            )),
            None => {}
        }
    }
    for (p, cap) in exceptions {
        if !files.iter().any(|(rel, _)| rel == p) {
            out.push(format!(
                "exception {p} ({cap}) names a file that does not exist: remove it"
            ));
        } else if *cap <= ceiling {
            out.push(format!(
                "exception {p} ({cap}) is within the ceiling: remove it"
            ));
        }
    }
    out
}

#[test]
fn split_codegen_modules_stay_under_the_line_ceiling() {
    let files = measured();
    assert!(
        files.len() > DIRS.len(),
        "expected the split modules under {DIRS:?}, found {files:?}"
    );
    let problems = violations(&files, CEILING, EXCEPTIONS);
    assert!(
        problems.is_empty(),
        "split codegen module size ratchet:\n{}",
        problems.join("\n")
    );
}

#[test]
fn retired_monolith_files_do_not_return() {
    for p in RETIRED {
        assert!(
            !root().join(p).exists(),
            "{p} is back: add the code to a module under {DIRS:?} instead"
        );
    }
}

#[test]
fn ratchet_catches_planted_oversize_and_stale_caps() {
    let ok = vec![("d/a.rs".to_string(), 10), ("d/big.rs".to_string(), 40)];
    assert!(violations(&ok, 20, &[("d/big.rs", 40)]).is_empty());
    let grown = vec![("d/a.rs".to_string(), 21), ("d/big.rs".to_string(), 41)];
    assert_eq!(
        violations(&grown, 20, &[("d/big.rs", 40)]).len(),
        2,
        "a file over the ceiling and an exception over its cap"
    );
    let shrunk = vec![("d/a.rs".to_string(), 10), ("d/big.rs".to_string(), 39)];
    assert_eq!(
        violations(&shrunk, 20, &[("d/big.rs", 40)]).len(),
        1,
        "a cap above the file's size must be lowered"
    );
    assert_eq!(
        violations(&ok, 20, &[("d/big.rs", 40), ("d/gone.rs", 30)]).len(),
        1,
        "a cap for a missing file"
    );
}
