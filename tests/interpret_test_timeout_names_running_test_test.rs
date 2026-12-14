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

//! `wj test --interpret --timeout SECS`: a test that never ends stops the run with exit status 124, and the run says
//! which test was running and in which file. Without the flag a hang printed nothing at all (results are reported
//! when every test is done), so the culprit had to be bisected by hand.

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn project(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (rel, text) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    dir
}

fn wj_test(dir: &TempDir, extra: &[&str]) -> (Option<i32>, String, String, Duration) {
    wj_test_in(dir, extra, None)
}

/// `wj test --interpret` with `tmp` as the child's temporary directory (where the per-test scratch directories go).
fn wj_test_in(dir: &TempDir, extra: &[&str], tmp: Option<&std::path::Path>) -> (Option<i32>, String, String, Duration) {
    let start = Instant::now();
    let mut cmd = Command::new(WJ);
    cmd.arg("test").arg("--interpret").args(extra).arg("t").current_dir(dir.path()).env_remove("WJ_AGENT");
    if let Some(t) = tmp {
        cmd.env("TMPDIR", t).env("TMP", t).env("TEMP", t);
    }
    let o = cmd.output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned(), start.elapsed())
}

const HANGS: &str = "@test\nfn test_finishes() {\n    assert_eq(1 + 1, 2)\n}\n\n@test\nfn test_spins_forever() {\n    let mut n = 0\n    loop {\n        n = n + 1\n    }\n}\n";

#[test]
fn timeout_names_the_running_test_and_its_file() {
    let dir = project(&[("t/spin_test.wj", HANGS)]);
    let (code, out, err, took) = wj_test(&dir, &["--timeout", "2"]);
    assert_eq!(code, Some(124), "a timed-out run exits with status 124\nstdout:\n{out}\nstderr:\n{err}");
    assert!(out.contains("test test_spins_forever ... TIMEOUT"), "stdout names the running test:\n{out}");
    assert!(
        err.contains("test `test_spins_forever` in") && err.contains("spin_test.wj") && err.contains("--timeout 2"),
        "stderr names the test, its file and the limit:\n{err}"
    );
    assert!(!out.contains("test_finishes ... TIMEOUT") && !err.contains("test_finishes"), "the finished test is not blamed:\n{out}\n{err}");
    assert!(took < Duration::from_secs(60), "the watchdog must stop the run soon after the limit (took {took:?})");
}

#[test]
fn timeout_leaves_tests_within_the_limit_alone() {
    let dir = project(&[("t/ok_test.wj", "@test\nfn test_quick() {\n    assert_eq(2 * 3, 6)\n}\n")]);
    let (code, out, err, _) = wj_test(&dir, &["--timeout", "30"]);
    assert_eq!(code, Some(0), "stdout:\n{out}\nstderr:\n{err}");
    assert!(out.contains("1 passed; 0 failed") && !out.contains("TIMEOUT"), "{out}");
}

#[test]
fn timeout_rejects_zero_seconds() {
    let dir = project(&[("t/ok_test.wj", "@test\nfn test_quick() {\n    assert(true)\n}\n")]);
    let (code, out, err, _) = wj_test(&dir, &["--timeout", "0"]);
    assert_eq!(code, Some(2), "clap rejects a zero limit\nstdout:\n{out}\nstderr:\n{err}");
    assert!(err.contains("--timeout"), "{err}");
}

#[test]
fn timeout_leaves_no_scratch_directory_behind() {
    let dir = project(&[("t/spin_test.wj", HANGS)]);
    let tmp = TempDir::new().unwrap();
    let (code, out, err, _) = wj_test_in(&dir, &["--timeout", "2"], Some(tmp.path()));
    assert_eq!(code, Some(124), "stdout:\n{out}\nstderr:\n{err}");
    let left: Vec<String> = fs::read_dir(tmp.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("wj-scratch-"))
        .collect();
    assert!(left.is_empty(), "a timed-out run must remove its wj-scratch-<pid>-* directories, left: {left:?}");
}

#[test]
fn timeout_with_json_keeps_stdout_one_json_document() {
    let dir = project(&[("t/spin_test.wj", HANGS)]);
    let (code, out, err, _) = wj_test(&dir, &["--json", "--timeout", "2"]);
    assert_eq!(code, Some(124), "stdout:\n{out}\nstderr:\n{err}");
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("stdout must be one JSON document ({e}):\n{out}"));
    assert_eq!(doc["success"], false, "{out}");
    assert_eq!(doc["timed_out"]["name"], "test_spins_forever", "{out}");
    assert_eq!(doc["timed_out"]["limit_secs"], 2, "{out}");
    assert!(err.contains("test test_spins_forever ... TIMEOUT") && err.contains("--timeout 2"), "the plain line goes to stderr:\n{err}");
}

/// The stop contract of the two engines is one: the test ends at the first poll after the limit, the loop prints its
/// summary and the process exits 124 by itself. The exit fallback (`test_watchdog.rs`, `GRACE`) is for a test blocked
/// in a host call, and it prints no summary and takes `limit + GRACE` at least: both tell it apart from the
/// cooperative stop. The bound is the fallback's earliest exit (limit 1 s + GRACE 3 s).
fn assert_stops_cooperatively(spin: &str, label: &str) {
    let dir = project(&[("t/spin_test.wj", spin)]);
    let (code, out, err, took) = wj_test(&dir, &["--timeout", "1"]);
    assert_eq!(code, Some(124), "{label}: a timed-out run exits with status 124\nstdout:\n{out}\nstderr:\n{err}");
    assert!(out.contains("test test_spins_forever ... TIMEOUT"), "{label}: stdout names the running test:\n{out}");
    assert!(
        out.contains("test result: FAILED") && out.contains("1 timed out") && !out.contains("test result: ok"),
        "{label}: the cooperative stop prints the summary, and it reports the failure (the exit fallback prints none):\n{out}\n{err}"
    );
    assert!(took < Duration::from_millis(3900), "{label}: the stop must be cooperative, not the 3 s exit fallback (took {took:?})\n{out}\n{err}");
}

#[test]
fn timeout_stops_a_loop_statement_cooperatively() {
    assert_stops_cooperatively(HANGS, "loop");
}

#[test]
fn timeout_stops_a_hot_while_loop_in_machine_code_cooperatively() {
    let spin = "@test\nfn test_spins_forever() {\n    let mut n = 0\n    while n >= 0 {\n        n = n + 1\n        if n > 1000 {\n            n = 0\n        }\n    }\n}\n";
    assert_stops_cooperatively(spin, "while");
}

#[test]
fn timeout_stops_a_hot_for_range_loop_in_machine_code_cooperatively() {
    let spin = "@test\nfn test_spins_forever() {\n    let mut n = 0\n    for i in 0..4000000000000 {\n        n = (n + i) % 1000\n    }\n    assert_eq(n, 0)\n}\n";
    assert_stops_cooperatively(spin, "for range");
}

#[test]
fn timeout_stops_a_call_heavy_test_without_loops_cooperatively() {
    let spin = "fn fib(n: int) -> int {\n    if n < 2 {\n        return n\n    }\n    return fib(n - 1) + fib(n - 2)\n}\n\n@test\nfn test_spins_forever() {\n    assert_eq(fib(70), 1)\n}\n";
    assert_stops_cooperatively(spin, "recursion");
}

#[test]
fn timeout_stops_a_for_each_loop_cooperatively() {
    let spin = "@test\nfn test_spins_forever() {\n    let mut xs: Vec<int> = Vec::new()\n    for i in 0..1000 {\n        xs.push(i)\n    }\n    let mut n = 0\n    loop {\n        for x in xs {\n            n = (n + x) % 7\n        }\n    }\n}\n";
    assert_stops_cooperatively(spin, "for each");
}

#[test]
fn timeout_stops_the_tree_walker_the_same_way() {
    let dir = project(&[("t/spin_test.wj", HANGS)]);
    let mut cmd = Command::new(WJ);
    cmd.args(["test", "--interpret", "--timeout", "1", "t"]).current_dir(dir.path()).env_remove("WJ_AGENT").env("WJ_TEST_ENGINE", "walker");
    let start = Instant::now();
    let o = cmd.output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(124), "{out}");
    assert!(out.contains("test result: FAILED") && out.contains("1 timed out"), "{out}");
    assert!(start.elapsed() < Duration::from_millis(3900), "took {:?}", start.elapsed());
}
