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

//! `std::env::temp_dir()` is declared in `std/env/mod.wj` and runs interpreted; the compiled runtime's `env` module
//! had no `temp_dir` (rustc E0425, drift finding 10 in docs/drift/findings.md). Both engines must accept the call,
//! and both must return an existing absolute directory (the interpreter's may be a private scratch directory).

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const PROGRAM: &str = r#"
use std::env

fn main() {
    let dir = env::temp_dir()
    let other = env.temp_dir()
    println("absolute=${dir.starts_with("/") || dir.contains(":")}")
    println("same=${dir == other}")
}
"#;

#[test]
fn env_temp_dir_runs_interpreted_and_compiled() {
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
    let interp_out = String::from_utf8_lossy(&interp.stdout).to_string();
    assert!(interp_out.contains("absolute=true") && interp_out.contains("same=true"), "interpreted: {interp_out}");

    let out = tmp.path().join("build");
    let build = Command::new(WJ).args(["build", "--no-lint"]).arg(&src).arg("--output").arg(&out).output().expect("wj build");
    assert!(
        build.status.success(),
        "compiled build of env::temp_dir() failed (E0425 before the fix):\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new("cargo").current_dir(&out).args(["run", "--quiet"]).output().expect("cargo run");
    assert!(run.status.success(), "compiled run failed:\n{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout), interp_out, "compiled and interpreted output differ");
}
