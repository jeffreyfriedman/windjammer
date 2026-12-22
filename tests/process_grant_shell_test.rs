//! t-3c3e65: a narrow `process` grant covers one program, not every program a shell command line runs.
//!
//! `process::run_with_args("echo hi && touch MARK", [])` used to pass a `process = ["echo"]` grant (the gate looked at the
//! first word) and then executed the whole line through `sh -c`. Each case runs under `--allow process=echo` in a fresh
//! directory and asserts that the second command never ran (no marker file), not just that something was printed.
//! The control case proves the grant still lets the granted program itself run.
#![cfg(unix)]

use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(body: &str) -> (String, String, bool) {
    let dir = tempfile::TempDir::new().unwrap();
    let p = dir.path().join("main.wj");
    let src = format!("use std::process\n\nfn main() {{\n    match {body} {{\n        Ok(o) => println(\"ok: ${{o}}\"),\n        Err(e) => println(\"err: ${{e}}\"),\n    }}\n}}\n");
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ)
        .args(["run", "--interpret", "--no-lint", "--allow", "process=echo"])
        .arg(&p)
        .current_dir(dir.path())
        .env_remove("WJ_CAPS")
        .output()
        .unwrap();
    let marker = dir.path().join("MARK").exists();
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned(), marker)
}

#[test]
fn run_with_args_refuses_shell_syntax_under_a_narrow_grant() {
    for cmd in ["echo hi && touch MARK", "echo hi ; touch MARK", "echo hi | touch MARK", "echo $(touch MARK)", "echo hi\ntouch MARK"] {
        let body = format!("process::run_with_args({cmd:?}, [])");
        let (out, err, marker) = run(&body);
        assert!(!marker, "`{cmd}` ran the second command\nstdout: {out}\nstderr: {err}");
        assert!(!out.starts_with("ok:"), "`{cmd}` was not refused\nstdout: {out}\nstderr: {err}");
    }
}

#[test]
fn run_and_run_with_output_deny_shell_syntax_under_a_narrow_grant() {
    for f in ["run", "run_with_output", "run_inherit"] {
        let call = if f == "run" { "process::run(\"echo hi && touch MARK\")".to_string() } else if f == "run_with_output" { "process::run_with_output(\"echo hi && touch MARK\", [])".to_string() } else { "process::run_inherit(\"echo hi && touch MARK\", [])".to_string() };
        let (out, err, marker) = run(&call);
        assert!(!marker, "{f}: the second command ran\nstdout: {out}\nstderr: {err}");
        assert!(err.contains("capability denied: process(sh)"), "{f}: stdout: {out}\nstderr: {err}");
    }
}

#[test]
fn the_granted_program_itself_still_runs() {
    let (out, err, _) = run("process::run_with_args(\"echo\", [\"hi\"])");
    assert!(out.starts_with("ok:"), "stdout: {out}\nstderr: {err}");
}
