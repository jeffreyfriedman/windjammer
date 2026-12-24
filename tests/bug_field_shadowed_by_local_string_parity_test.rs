#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
))]

//! #125: `let value = "caption"` made codegen treat the unrelated field access `c.value` (an `int`) as
//! static text, so the call `double(c.value)` became `double(c.value.to_string())` and rustc rejected it (WJ0003).
//! The interpreter was right. Both engines must print the same output; the interpreter runs first and defines it.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const PROGRAM: &str = include_str!("fixtures/field_shadowed_by_local_string.wj");
const EXPECTED: &str = "caption\n14\n8\nhi!\n10\ntag!\ncaption\n14\n";

#[test]
fn field_named_like_local_string_runs_interpreted_and_compiled() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("main.wj");
    fs::write(&src, PROGRAM).unwrap();

    let interp = Command::new(WJ)
        .args(["run", "--interpret", "--no-lint"])
        .arg(&src)
        .current_dir(tmp.path())
        .output()
        .expect("wj run --interpret");
    assert!(interp.status.success(), "interpreted run failed:\n{}", String::from_utf8_lossy(&interp.stderr));
    let interp_out = String::from_utf8_lossy(&interp.stdout).replace("\r\n", "\n");
    assert_eq!(interp_out, EXPECTED, "interpreted output");

    let out = tmp.path().join("build");
    let build = Command::new(WJ).args(["build", "--no-lint"]).arg(&src).arg("--output").arg(&out).output().expect("wj build");
    assert!(
        build.status.success(),
        "compiled build failed (WJ0003 before the fix: `c.value` was taken for the local string `value`):\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new("cargo").current_dir(&out).args(["run", "--quiet"]).output().expect("cargo run");
    assert!(run.status.success(), "compiled run failed:\n{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"), interp_out, "compiled and interpreted output differ");
}
