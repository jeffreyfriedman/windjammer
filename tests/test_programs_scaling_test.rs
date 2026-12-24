#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
))]

//! `wj test` over a directory of test files finds the program of every test file (`check::build_gates::test_programs`).
//! The work it does must grow with the size of the project (modules + test files), not with their product: every
//! file is read and parsed once for the whole run, and every path is canonicalized once, however many test files
//! reach it. The gate counts the work (no timing): a generated package of N modules, each test file reaching all of
//! them, at two sizes. Before the memo, N modules and M test files cost N x M reads and canonicalizations.

use std::path::{Path, PathBuf};
use windjammer::check::build_gates::test_programs_counted;

/// A package of `modules` chained modules (`m0` uses `m1` uses ...) and `tests` test files, each using `m0`, so each
/// test file reaches every module. Returns the test files.
fn package(root: &Path, modules: usize, tests: usize) -> Vec<PathBuf> {
    let write = |rel: String, text: String| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("wj.toml".into(), "[package]\nname = \"scaling\"\nversion = \"0.1.0\"\n".into());
    let mods: String = (0..modules).map(|i| format!("pub mod m{i};\n")).collect();
    write("src/lib.wj".into(), mods);
    for i in 0..modules {
        let next = if i + 1 < modules { format!("use crate::m{}::f{}\n\n", i + 1, i + 1) } else { String::new() };
        let body = if i + 1 < modules { format!("f{}()", i + 1) } else { String::new() };
        write(format!("src/m{i}.wj"), format!("{next}pub fn f{i}() {{\n    {body}\n}}\n"));
    }
    (0..tests)
        .map(|t| {
            let rel = format!("tests/t{t}_test.wj");
            write(rel.clone(), format!("use crate::m0::f0\n\n@test\nfn runs_{t}() {{\n    f0()\n}}\n"));
            root.join(rel)
        })
        .collect()
}

/// (file reads, canonicalizes, stats) of `test_programs` over a generated package.
fn work(modules: usize, tests: usize) -> (usize, usize, usize) {
    let dir = tempfile::tempdir().unwrap();
    let files = package(dir.path(), modules, tests);
    let (programs, counts) = test_programs_counted(&files).unwrap();
    assert_eq!(programs.len(), 1, "one program for the whole package");
    (counts.file_reads, counts.canonicalizes, counts.stats)
}

#[test]
fn test_programs_work_is_linear_in_modules_plus_test_files() {
    for (n, m) in [(10, 5), (40, 20), (80, 40)] {
        let (reads, canons, stats) = work(n, m);
        let size = n + m;
        // each file read and parsed once; each path canonicalized and stat-ed a bounded number of times
        assert!(reads <= size + 2, "{n} modules x {m} tests: {reads} reads, more than {}", size + 2);
        assert!(canons <= 4 * size + 16, "{n} modules x {m} tests: {canons} canonicalizes, more than {}", 4 * size + 16);
        assert!(stats <= 8 * size + 16, "{n} modules x {m} tests: {stats} stats, more than {}", 8 * size + 16);
    }
}

#[test]
fn the_counts_do_not_depend_on_how_many_test_files_reach_a_module() {
    // doubling the test files adds work per new file, never per (new file x module)
    let (reads_a, canons_a, _) = work(30, 10);
    let (reads_b, canons_b, _) = work(30, 20);
    assert!(reads_b - reads_a <= 10 + 2, "10 more test files cost {} more reads", reads_b - reads_a);
    assert!(canons_b - canons_a <= 4 * 10 + 8, "10 more test files cost {} more canonicalizes", canons_b - canons_a);
}
