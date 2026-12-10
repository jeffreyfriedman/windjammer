#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! `wj test --interpret`: a file that does not parse is skipped and reported (not fatal), a doctest failure does not
//! stop the tests, and the run still exits non-zero in both cases so it never turns silently green (audit 2026-12-09, rank 5).

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(dir: &Path, name: &str, content: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn run(cwd: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let o = Command::new(WJ).arg("test").arg("--interpret").args(args).current_dir(cwd).output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
}

fn project() -> TempDir {
    let d = TempDir::new().unwrap();
    write(d.path(), "wj.toml", "[package]\nname = \"r\"\nversion = \"0.1.0\"\n");
    write(d.path(), "good_test.wj", "@test\nfn test_good() {\n    assert_eq(1 + 1, 2)\n}\n");
    d
}

#[test]
fn unparseable_test_file_is_skipped_reported_and_fails_the_run() {
    let d = project();
    write(d.path(), "broken_test.wj", "@test\nfn test_broken( {\n    assert(true\n");
    let (code, out, err) = run(d.path(), &[]);
    assert!(out.contains("test_good ... ok"), "the good file's tests must still run:\n{out}{err}");
    assert!(format!("{out}{err}").contains("broken_test.wj"), "the skipped file is named:\n{out}{err}");
    assert!(format!("{out}{err}").contains("could not be scanned"), "{out}{err}");
    assert_eq!(code, Some(1), "a skipped file must keep the exit status non-zero:\n{out}{err}");
}

#[test]
fn doctest_failure_does_not_stop_the_tests_and_still_fails_the_run() {
    let d = project();
    write(d.path(), "lib.wj", "/// Adds.\n///\n/// ```wj\n/// assert_eq(1, 2)\n/// ```\npub fn f() -> int {\n    1\n}\n");
    let (code, out, err) = run(d.path(), &[]);
    assert!(out.contains("test_good ... ok"), "tests must run after a doctest failure:\n{out}{err}");
    assert_eq!(code, Some(1), "{out}{err}");
}

#[test]
fn clean_project_still_passes() {
    let d = project();
    let (code, out, err) = run(d.path(), &[]);
    assert_eq!(code, Some(0), "{out}{err}");
}
