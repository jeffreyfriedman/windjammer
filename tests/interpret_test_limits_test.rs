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
//! fails with the limit's own message, the other tests still run, and the run exits 124 at the end. Every run here also
//! passes `--timeout` (60 s unless a test sets its own), so a regression cannot hang CI.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const SPINS: &str = "@test\nfn test_finishes() {\n    assert_eq(1 + 1, 2)\n}\n\n@test\nfn test_spins_forever() {\n    let mut n = 0\n    loop {\n        n = n + 1\n    }\n}\n";

fn run(src: &str, extra: &[&str]) -> (Option<i32>, String, String) {
    run_with_timeout(src, extra, "60")
}

/// `--timeout` takes one value, so a test that wants its own passes it here rather than in `extra`.
fn run_with_timeout(src: &str, extra: &[&str], timeout: &str) -> (Option<i32>, String, String) {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("t")).unwrap();
    fs::write(dir.path().join("t/spin_test.wj"), src).unwrap();
    let o = Command::new(WJ)
        .arg("test")
        .arg("--interpret")
        .args(["--timeout", timeout])
        .args(extra)
        .arg("t")
        .current_dir(dir.path())
        .env_remove("WJ_AGENT")
        .output()
        .unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn an_infinite_loop_test_under_a_wall_limit_exits_124() {
    let (code, out, err) = run(SPINS, &["--limits", "wall=1"]);
    assert_eq!(code, Some(124), "stdout:\n{out}\nstderr:\n{err}");
    assert!(out.contains("limit exceeded: wall time") && out.contains("test_spins_forever"), "{out}");
}

#[test]
fn a_fuel_limit_fails_the_test_too() {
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

#[test]
fn the_other_tests_still_run_after_one_breaches() {
    let src = "@test\nfn test_spins_forever() {\n    let mut n = 0\n    loop {\n        n = n + 1\n    }\n}\n\n@test\nfn test_after() {\n    assert_eq(1 + 1, 2)\n}\n";
    let (code, out, _) = run(src, &["--limits", "fuel=100000"]);
    assert_eq!(code, Some(124), "{out}");
    assert!(out.contains("test_spins_forever ... FAILED") && out.contains("test_after ... ok"), "{out}");
}

#[test]
fn limits_and_timeout_work_together() {
    // the limit trips first (1 s) and the run ends with 124 well before the 30 s timeout
    let (code, out, _) = run_with_timeout(SPINS, &["--limits", "wall=1"], "30");
    assert_eq!(code, Some(124), "{out}");
    assert!(out.contains("limit exceeded: wall time"), "{out}");
}

#[test]
fn the_json_report_names_the_limit_that_tripped() {
    let (code, out, _) = run(SPINS, &["--json", "--limits", "fuel=100000"]);
    assert_eq!(code, Some(124), "{out}");
    let doc: serde_json::Value = serde_json::from_str(&out).expect("one JSON document");
    let tests = doc["tests"].as_array().unwrap();
    let spin = tests.iter().find(|t| t["name"] == "test_spins_forever").unwrap();
    let fine = tests.iter().find(|t| t["name"] == "test_finishes").unwrap();
    assert_eq!(spin["limit"], "fuel", "{out}");
    assert!(fine["limit"].is_null(), "{out}");
}

#[test]
fn a_test_failing_with_the_limit_text_is_an_ordinary_failure_without_limits() {
    let src = "@test\nfn test_says_it() {\n    panic(\"limit exceeded: fuel (my own words)\")\n}\n";
    let (code, out, _) = run(src, &[]);
    assert_eq!(code, Some(1), "{out}");
    // and under --limits too: the kind decides, not the text
    let (code, out, _) = run(src, &["--limits", "wall=30"]);
    assert_eq!(code, Some(1), "{out}");
}
