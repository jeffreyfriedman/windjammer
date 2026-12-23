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
    let src = format!("use std::process\n\nfn main() {{\n    match {body} {{\n        Ok(_) => println(\"ok\"),\n        Err(e) => println(\"err: ${{e}}\"),\n    }}\n}}\n");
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
        assert!(!out.starts_with("ok"), "`{cmd}` was not refused\nstdout: {out}\nstderr: {err}");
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
    assert!(out.starts_with("ok"), "stdout: {out}\nstderr: {err}");
}

/// B1: with an argument list the program is executed as one literal string, so the grant must match that whole string.
/// `echo /../../bin/sh` has the first word `echo` (the granted name) but runs a different program; every entry point
/// that executes arg 0 literally refuses it with the same message, before anything is executed.
#[test]
fn a_program_string_with_whitespace_is_refused_on_every_exec_entry_point() {
    let entries = [
        "process::run_with_args(PROG, [\"-c\", \"touch MARK\"])",
        "process::run_with_output(PROG, [\"-c\", \"touch MARK\"])",
        "process::run_inherit(PROG, [\"-c\", \"touch MARK\"])",
        "subprocess::spawn(PROG, [\"-c\", \"touch MARK\"])",
    ];
    for prog in ["echo /../../../../bin/sh", "echo\t/bin/sh", "echo ", " echo"] {
        for e in entries {
            let body = e.replace("PROG", &format!("{prog:?}"));
            let (out, err, marker) = run(&body);
            assert!(!marker, "{body}: the program ran\nstdout: {out}\nstderr: {err}");
            let denied = err.contains("capability denied: process");
            let refused = out.starts_with("err: process program must be a single name or path without whitespace");
            assert!(denied || refused, "{body}: neither denied nor refused\nstdout: {out}\nstderr: {err}");
        }
    }
}

/// Windows spellings of the granted name: a backslash path and `.exe` are different programs from `echo`, so the grant
/// (matched by exact name, or exact path) does not cover them, and nothing runs.
#[test]
fn windows_spellings_do_not_borrow_the_granted_name() {
    for prog in ["echo.exe", "echo\\..\\sh", "C:\\Windows\\System32\\echo.exe", ".\\echo"] {
        let body = format!("process::run_with_args({prog:?}, [\"-c\", \"touch MARK\"])");
        let (out, err, marker) = run(&body);
        assert!(!marker, "{prog}: the program ran\nstdout: {out}\nstderr: {err}");
        assert!(err.contains("capability denied: process"), "{prog}: stdout: {out}\nstderr: {err}");
    }
}
