//! t-3c3e65: a narrow `process` grant covers one program, not every program a shell command line runs.
//!
//! `process::run_with_args("echo hi && touch MARK", [])` used to pass a `process = ["echo"]` grant (the gate looked at the
//! first word) and then executed the whole line through `sh -c`. Each refusal case runs under `--allow process=echo` in a
//! fresh directory and asserts the exact refusal text and that the second command never ran (no marker file). The same
//! command under `process=*` or with no gate does create the marker, which proves the marker is the file the command
//! writes, and a path with a space in it still runs there.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// How a run is gated: an `--allow` spec, or no capability gate at all (`WJ_CAPS=off`).
#[derive(Clone, Copy)]
enum Gate<'a> {
    Allow(&'a str),
    Off,
}

/// Run `main_body` as the body of `main` in `dir` (also the working directory); returns (stdout, stderr).
fn wj_in(dir: &Path, gate: Gate, main_body: &str) -> (String, String) {
    let p = dir.join("main.wj");
    std::fs::write(
        &p,
        format!("use std::process\nuse std::subprocess\n\nfn main() {{\n{main_body}\n}}\n"),
    )
    .unwrap();
    let mut c = Command::new(WJ);
    c.args(["run", "--interpret", "--no-lint"]);
    match gate {
        Gate::Allow(spec) => {
            c.args(["--allow", spec]).env_remove("WJ_CAPS");
        }
        Gate::Off => {
            c.env("WJ_CAPS", "off");
        }
    }
    let o = c.arg(&p).current_dir(dir).output().unwrap();
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// A `match` that prints `ok: <value>` for a string result, `ok` for any other, and `err: <error>`.
fn report(expr: &str, shows_value: bool) -> String {
    let ok = if shows_value {
        "Ok(v) => println(\"ok: ${v}\")"
    } else {
        "Ok(_) => println(\"ok\")"
    };
    format!(
        "    match {expr} {{\n        {ok},\n        Err(e) => println(\"err: ${{e}}\"),\n    }}"
    )
}

/// The four entries that execute arg 0 as one literal program, called with `prog` and `args` (a wj list literal).
/// `subprocess::spawn` waits for the child, so whatever it writes exists when wj exits.
fn entry_call(entry: &str, prog: &str, args: &str) -> String {
    let p = format!("{prog:?}");
    match entry {
        "run_with_args" => report(&format!("process::run_with_args({p}, {args})"), true),
        "run_with_output" => report(&format!("process::run_with_output({p}, {args})"), false),
        "run_inherit" => report(&format!("process::run_inherit({p}, {args})"), false),
        "spawn" => format!(
            "    match subprocess::spawn({p}, {args}) {{\n        Ok(h) => {{\n            let st = subprocess::wait(h)\n            println(\"ok\")\n        }}\n        Err(e) => println(\"err: ${{e}}\"),\n    }}"
        ),
        _ => unreachable!("{entry}"),
    }
}

const ENTRIES: [&str; 4] = ["run_with_args", "run_with_output", "run_inherit", "spawn"];

fn refusal(prog: &str) -> String {
    format!("err: process program must be a single name or path without whitespace under a narrowed process grant: {prog:?}\n")
}

const SHELL_LINES: [&str; 5] = [
    "echo hi && touch MARK",
    "echo hi ; touch MARK",
    "echo hi | touch MARK",
    "echo $(touch MARK)",
    "echo hi\ntouch MARK",
];

#[test]
fn run_with_args_refuses_shell_syntax_under_a_narrow_grant() {
    for cmd in SHELL_LINES {
        let dir = tempfile::TempDir::new().unwrap();
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow("process=echo"),
            &report(&format!("process::run_with_args({cmd:?}, [])"), true),
        );
        assert!(
            !dir.path().join("MARK").exists(),
            "`{cmd}` ran the second command\nstdout: {out}\nstderr: {err}"
        );
        let want = format!("err: shell syntax is not allowed in run_with_args (use process::run under a `sh` grant): {cmd}\n");
        assert_eq!(out, want, "`{cmd}` was not refused\nstderr: {err}");
    }
}

/// Positive control for the marker check above: without a narrowed grant the same line runs through `sh -c` and the
/// marker appears in the directory the test watches.
#[test]
fn shell_syntax_in_run_with_args_runs_without_a_narrowed_grant() {
    for gate in [Gate::Allow("process=*"), Gate::Off] {
        let dir = tempfile::TempDir::new().unwrap();
        let (out, err) = wj_in(
            dir.path(),
            gate,
            &report(
                "process::run_with_args(\"echo hi && touch MARK\", [])",
                true,
            ),
        );
        assert!(out.starts_with("ok: hi"), "stdout: {out}\nstderr: {err}");
        assert!(
            dir.path().join("MARK").exists(),
            "the marker was not created\nstdout: {out}\nstderr: {err}"
        );
    }
}

#[test]
fn run_and_run_with_output_deny_shell_syntax_under_a_narrow_grant() {
    for f in ["run", "run_with_output", "run_inherit"] {
        let call = if f == "run" {
            "process::run(\"echo hi && touch MARK\")".to_string()
        } else {
            format!("process::{f}(\"echo hi && touch MARK\", [])")
        };
        let dir = tempfile::TempDir::new().unwrap();
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow("process=echo"),
            &report(&call, false),
        );
        assert!(
            !dir.path().join("MARK").exists(),
            "{f}: the second command ran\nstdout: {out}\nstderr: {err}"
        );
        assert!(
            err.contains("capability denied: process(sh)"),
            "{f}: stdout: {out}\nstderr: {err}"
        );
    }
}

#[test]
fn the_granted_program_itself_still_runs() {
    let dir = tempfile::TempDir::new().unwrap();
    let (out, err) = wj_in(
        dir.path(),
        Gate::Allow("process=echo"),
        &report("process::run_with_args(\"echo\", [\"hi\"])", true),
    );
    assert!(out.starts_with("ok: hi"), "stdout: {out}\nstderr: {err}");
}

/// `echo /../../bin/sh` has the first word `echo` (the granted name) but, with a directory named `echo ` in the working
/// directory, executes `/bin/sh`. Every entry that executes arg 0 literally refuses it under a narrowed grant, before
/// anything runs; the same call under `process=*` does run `sh` and create the marker.
#[test]
fn a_program_string_with_whitespace_is_refused_on_every_exec_entry_point() {
    let up = "/..".repeat(24);
    let exploits = [
        ("echo ", format!("echo {up}/bin/sh")),
        ("echo\t", format!("echo\t{up}/bin/sh")),
    ];
    let args = "[\"-c\", \"touch MARK\"]";
    for (trap, prog) in &exploits {
        for e in ENTRIES {
            let dir = tempfile::TempDir::new().unwrap();
            std::fs::create_dir(dir.path().join(trap)).unwrap();
            let (out, err) = wj_in(
                dir.path(),
                Gate::Allow("process=echo"),
                &entry_call(e, prog, args),
            );
            assert!(
                !dir.path().join("MARK").exists(),
                "{e}({prog:?}): the program ran\nstdout: {out}\nstderr: {err}"
            );
            assert_eq!(out, refusal(prog), "{e}({prog:?})\nstderr: {err}");

            // positive control: the trap directory really does turn this string into `/bin/sh`
            let dir = tempfile::TempDir::new().unwrap();
            std::fs::create_dir(dir.path().join(trap)).unwrap();
            let (out, err) = wj_in(
                dir.path(),
                Gate::Allow("process=*"),
                &entry_call(e, prog, args),
            );
            assert!(dir.path().join("MARK").exists(), "{e}({prog:?}) under process=*: the marker was not created\nstdout: {out}\nstderr: {err}");
        }
    }
    for prog in ["echo ", " echo", "echo\u{a0}x"] {
        for e in ENTRIES {
            let dir = tempfile::TempDir::new().unwrap();
            let (out, err) = wj_in(
                dir.path(),
                Gate::Allow("process=echo"),
                &entry_call(e, prog, args),
            );
            assert!(
                !dir.path().join("MARK").exists(),
                "{e}({prog:?}): the program ran\nstdout: {out}\nstderr: {err}"
            );
            assert_eq!(out, refusal(prog), "{e}({prog:?})\nstderr: {err}");
        }
    }
    // a NUL is part of the first word, so `echo\0` is not the granted name: the gate denies it before the refusal
    for e in ENTRIES {
        let dir = tempfile::TempDir::new().unwrap();
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow("process=echo"),
            &entry_call(e, "echo\0", args),
        );
        assert!(
            !dir.path().join("MARK").exists(),
            "{e}: the program ran\nstdout: {out}\nstderr: {err}"
        );
        assert!(
            out.is_empty() && err.contains("capability denied: process(echo\0)"),
            "{e}\nstdout: {out}\nstderr: {err}"
        );
    }
}

/// A script at `<dir>/a b/tool` that prints `hi` and creates `RAN` in its working directory. It is called with one
/// argument because `run_with_args` with an empty list splits its program on whitespace (std/process.wj).
fn script_with_a_space(dir: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let sub = dir.join("a b");
    std::fs::create_dir(&sub).unwrap();
    let tool = sub.join("tool");
    std::fs::write(&tool, "#!/bin/sh\necho hi\ntouch RAN\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    tool.to_str().unwrap().to_string()
}

/// B2: an unrestricted grant, or no gate, allows every program, so a path with a space in it (`C:\Program Files\..`,
/// `/Users/A B/..`) runs through every entry, as it does in the compiled runtime.
#[test]
fn a_path_with_a_space_runs_without_a_narrowed_grant() {
    for gate in [Gate::Allow("process=*"), Gate::Off] {
        for e in ENTRIES {
            let dir = tempfile::TempDir::new().unwrap();
            let tool = script_with_a_space(dir.path());
            let (out, err) = wj_in(dir.path(), gate, &entry_call(e, &tool, "[\"x\"]"));
            assert!(
                dir.path().join("RAN").exists(),
                "{e}({tool:?}) did not run\nstdout: {out}\nstderr: {err}"
            );
            if e == "run_with_args" {
                assert_eq!(out, "ok: hi\n\n", "{e}\nstderr: {err}");
            } else if e == "run_inherit" {
                assert_eq!(out, "hi\nok\n", "{e}\nstderr: {err}");
            } else {
                assert_eq!(out, "ok\n", "{e}\nstderr: {err}");
            }
        }
    }
}

/// The same path under a narrowed grant whose pattern is its first word (`<dir>/a`, which the gate matches as an exact
/// path) is refused on every entry, and nothing runs.
#[test]
fn a_path_with_a_space_is_refused_under_a_narrowed_grant() {
    for e in ENTRIES {
        let dir = tempfile::TempDir::new().unwrap();
        let tool = script_with_a_space(dir.path());
        let first_word = tool.split_whitespace().next().unwrap().to_string();
        let spec = format!("process={first_word}");
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow(&spec),
            &entry_call(e, &tool, "[\"x\"]"),
        );
        assert!(
            !dir.path().join("RAN").exists(),
            "{e}({tool:?}) ran\nstdout: {out}\nstderr: {err}"
        );
        assert_eq!(out, refusal(&tool), "{e}\nstderr: {err}");
    }
}

/// Windows spellings of the granted name: a backslash path and `.exe` are different programs from `echo`, so the grant
/// (matched by exact name, or exact path) does not cover them, and nothing runs.
#[test]
fn windows_spellings_do_not_borrow_the_granted_name() {
    for prog in ["echo.exe", "echo\\..\\sh", "C:\\Windows\\System32\\echo.exe", ".\\echo"] {
        let dir = tempfile::TempDir::new().unwrap();
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow("process=echo"),
            &report(
                &format!("process::run_with_args({prog:?}, [\"-c\", \"touch MARK\"])"),
                true,
            ),
        );
        assert!(
            !dir.path().join("MARK").exists(),
            "{prog}: the program ran\nstdout: {out}\nstderr: {err}"
        );
        assert!(
            err.contains("capability denied: process"),
            "{prog}: stdout: {out}\nstderr: {err}"
        );
    }
}
