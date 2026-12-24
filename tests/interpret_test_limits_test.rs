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

//! `wj test --interpret --limits`: each test runs under the resource limits of `wj run --limits`. A test that exceeds one
//! fails with the limit's own message and ends the run with exit status 124.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const SPINS: &str = "@test\nfn test_finishes() {\n    assert_eq(1 + 1, 2)\n}\n\n@test\nfn test_spins_forever() {\n    let mut n = 0\n    loop {\n        n = n + 1\n    }\n}\n";

fn run(src: &str, extra: &[&str]) -> (Option<i32>, String, String) {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("t")).unwrap();
    fs::write(dir.path().join("t/spin_test.wj"), src).unwrap();
    let o = Command::new(WJ).arg("test").arg("--interpret").args(extra).arg("t").current_dir(dir.path()).env_remove("WJ_AGENT").output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn an_infinite_loop_test_under_a_wall_limit_exits_124() {
    let (code, out, err) = run(SPINS, &["--limits", "wall=1"]);
    assert_eq!(code, Some(124), "stdout:\n{out}\nstderr:\n{err}");
    assert!(out.contains("limit exceeded: wall time") && out.contains("test_spins_forever"), "{out}");
}

#[test]
fn a_fuel_limit_stops_the_test_too() {
    let (code, out, _) = run(SPINS, &["--limits", "fuel=100000"]);
    assert_eq!(code, Some(124), "{out}");
    assert!(out.contains("limit exceeded: fuel"), "{out}");
}

#[test]
fn tests_within_the_limits_pass_as_before() {
    let (code, out, err) = run("@test\nfn test_a() {\n    assert_eq(1 + 1, 2)\n}\n", &["--limits", "wall=30,fuel=10000000"]);
    assert_eq!(code, Some(0), "stdout:\n{out}\nstderr:\n{err}");
}

#[test]
fn a_bad_limit_is_refused_before_any_test_runs() {
    let (code, out, err) = run(SPINS, &["--limits", "speed=1"]);
    assert_ne!(code, Some(0), "{out}");
    assert!(err.contains("unknown limit `speed`"), "{err}");
}
