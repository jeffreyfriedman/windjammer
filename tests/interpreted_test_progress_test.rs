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

//! `wj test --interpret` shows its progress: one line saying what is checked before the first test, then each
//! test's line as the test ends (not all of them at the end). `--json` stdout stays one JSON document.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// A project with a quick test, then a test that runs for a while (a long loop).
fn project(dir: &Path) {
    std::fs::write(dir.join("wj.toml"), "[package]\nname = \"progress\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    let slow = "@test\nfn b_slow() {\n    let mut n = 0\n    while n < 30000000 {\n        n = n + 1\n    }\n    assert_eq(n, 30000000)\n}\n";
    std::fs::write(dir.join("tests/a_test.wj"), format!("@test\nfn a_quick() {{\n    assert_eq(1, 1)\n}}\n\n{slow}")).unwrap();
}

fn wj(dir: &Path, extra: &[&str]) -> Command {
    let mut c = Command::new(WJ);
    c.args(["test", "tests", "--interpret"]).args(extra).current_dir(dir).env("NO_COLOR", "1").env_remove("WJ_AGENT");
    c
}

#[test]
fn each_result_line_is_printed_when_the_test_ends() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let mut child = wj(dir.path(), &[]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let first = lines.next().expect("a first line").unwrap();
    assert!(first.starts_with("checking "), "what is checked comes first: {first}");
    let quick = lines.next().expect("the first test's line").unwrap();
    assert!(quick.contains("a_quick ... ok"), "{quick}");
    // the quick test's line is out while the slow one still runs
    assert!(child.try_wait().unwrap().is_none(), "the run ended before the first line was read: nothing was streamed");
    let rest: Vec<String> = lines.map(|l| l.unwrap()).collect();
    assert!(child.wait().unwrap().success());
    let all = rest.join("\n");
    let slow_at = all.find("b_slow ... ok").expect("the slow test's line");
    assert_eq!(all.matches("a_quick ... ok").count(), 0, "a result line is printed once:\n{all}");
    assert!(all[slow_at..].contains("test result: ok. 2 passed; 0 failed"), "{all}");
}

#[test]
fn json_stdout_is_one_document() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let out = wj(dir.path(), &["--json"]).output().unwrap();
    assert!(out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("stdout is exactly one JSON document");
    assert_eq!(doc["passed"], 2);
}

#[test]
fn a_failing_test_keeps_its_details_and_the_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("wj.toml"), "[package]\nname = \"progress\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::create_dir_all(dir.path().join("tests")).unwrap();
    std::fs::write(dir.path().join("tests/a_test.wj"), "@test\nfn fails() {\n    assert_eq(1, 2)\n}\n\n@test\nfn passes() {\n    assert_eq(1, 1)\n}\n").unwrap();
    let out = wj(dir.path(), &[]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1));
    assert!(text.contains("fails ... FAILED") && text.contains("passes ... ok"), "{text}");
    assert!(text.contains("---- fails ----"), "{text}");
    assert!(text.contains("test result: FAILED. 1 passed; 1 failed"), "{text}");
    assert_eq!(text.matches("fails ... FAILED").count(), 1, "{text}");
}
