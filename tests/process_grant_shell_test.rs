//! t-3c3e65, t-dfa8c1: a narrow `process` grant covers one program, not every program whose string starts with its name.
//!
//! The grant used to look at the first word of the program string while the whole string was executed: `echo /../../bin/sh`
//! passed a `process = ["echo"]` grant and ran `/bin/sh`, and `run_with_args("echo hi && touch MARK", [])` went through
//! `sh -c`. Compiled programs had a second hole: a literal `./x/echo` counted as `echo` at compile time, so the program
//! was built without a check. Each attack runs in a fresh directory and asserts the denial and that nothing ran (no marker
//! file); the same call under `process=*` does create the marker, which proves that the attack is real. The last tests
//! run the same attacks in a compiled program and compare it with the interpreter.
#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Output};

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

/// A `match` that prints `ok: <stdout>` for a finished child, `ok` for any other result, and `err: <error>`.
fn report(expr: &str, shows_value: bool) -> String {
    let ok = if shows_value {
        "Ok(v) => println(\"ok: ${v.stdout}\")"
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
        "command" => report(
            &format!("process::command({p}, {args}).run()"),
            true,
        ),
        "run_inherit" => report(&format!("process::run_inherit({p}, {args})"), false),
        "spawn" => format!(
            "    match subprocess::spawn({p}, {args}) {{\n        Ok(h) => {{\n            let st = subprocess::wait(h)\n            println(\"ok\")\n        }}\n        Err(e) => println(\"err: ${{e}}\"),\n    }}"
        ),
        _ => unreachable!("{entry}"),
    }
}

const ENTRIES: [&str; 4] = ["run_with_args", "command", "run_inherit", "spawn"];

/// The run stopped at the grant: nothing was printed and the denial names the whole program that would have run.
fn assert_denied(out: &str, err: &str, program: &str, what: &str) {
    assert!(
        out.is_empty() && err.contains(&format!("capability denied: process({program})\n")),
        "{what} was not denied\nstdout: {out}\nstderr: {err}"
    );
}

const SHELL_LINES: [&str; 5] = [
    "echo hi && touch MARK",
    "echo hi ; touch MARK",
    "echo hi | touch MARK",
    "echo $(touch MARK)",
    "echo hi\ntouch MARK",
];

#[test]
fn a_shell_line_is_denied_on_every_entry_point() {
    for cmd in SHELL_LINES {
        for e in ENTRIES {
            let dir = tempfile::TempDir::new().unwrap();
            let (out, err) = wj_in(
                dir.path(),
                Gate::Allow("process=echo"),
                &entry_call(e, cmd, "[]"),
            );
            assert!(
                !dir.path().join("MARK").exists(),
                "{e}({cmd:?}) ran the second command\nstdout: {out}\nstderr: {err}"
            );
            assert_denied(&out, &err, cmd, e);
        }
    }
}

/// Every entry executes one literal program on every grant, as the compiled program does: a shell line is not a program's
/// name. `sh -c` does run it, which proves that the marker is the file the line writes.
#[test]
fn a_shell_line_runs_only_through_sh_without_a_narrowed_grant() {
    let line = "echo hi && touch MARK";
    for gate in [Gate::Allow("process=*"), Gate::Off] {
        for e in ENTRIES {
            let dir = tempfile::TempDir::new().unwrap();
            let (out, err) = wj_in(dir.path(), gate, &entry_call(e, line, "[]"));
            assert!(
                out.starts_with("err: "),
                "{e}\nstdout: {out}\nstderr: {err}"
            );
            assert!(
                !dir.path().join("MARK").exists(),
                "{e}\nstdout: {out}\nstderr: {err}"
            );
            let (out, err) = wj_in(
                dir.path(),
                gate,
                &entry_call(e, "sh", &format!("[\"-c\", {line:?}]")),
            );
            assert!(
                dir.path().join("MARK").exists(),
                "{e}: no marker\nstdout: {out}\nstderr: {err}"
            );
        }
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
/// directory, executes `/bin/sh`. Every entry that executes arg 0 literally is denied under a narrowed grant, before
/// anything runs; the same call under `process=*` does run `sh` and create the marker.
#[test]
fn a_program_string_with_whitespace_is_denied_on_every_exec_entry_point() {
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
            assert_denied(&out, &err, prog, e);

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
    for prog in ["echo ", " echo", "echo\u{a0}x", "echo\0"] {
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
            assert_denied(&out, &err, prog, e);
        }
    }
}

/// A script at `<dir>/a b/tool` that prints `hi` and creates `RAN` in its working directory.
fn script_with_a_space(dir: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let sub = dir.join("a b");
    std::fs::create_dir(&sub).unwrap();
    let tool = sub.join("tool");
    std::fs::write(&tool, "#!/bin/sh\necho hi\ntouch RAN\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    tool.to_str().unwrap().to_string()
}

/// An unrestricted grant, no gate, and a grant that names the path all allow it, so a path with a space in it (`C:\Program Files\..`,
/// `/Users/A B/..`) runs through every entry, as it does in the compiled runtime.
#[test]
fn a_path_with_a_space_runs_when_every_program_or_that_path_is_granted() {
    for (gate, args) in [
        ("process=*", "[\"x\"]"),
        ("off", "[\"x\"]"),
        ("this path", "[]"),
    ] {
        for e in ENTRIES {
            let dir = tempfile::TempDir::new().unwrap();
            let tool = script_with_a_space(dir.path());
            let exact = format!("process={tool}");
            let gate = match gate {
                "off" => Gate::Off,
                "this path" => Gate::Allow(&exact),
                any => Gate::Allow(any),
            };
            let (out, err) = wj_in(dir.path(), gate, &entry_call(e, &tool, args));
            assert!(
                dir.path().join("RAN").exists(),
                "{e}({tool:?}) did not run\nstdout: {out}\nstderr: {err}"
            );
            if e == "run_with_args" || e == "command" {
                assert_eq!(out, "ok: hi\n\n", "{e}\nstderr: {err}");
            } else if e == "run_inherit" {
                assert_eq!(out, "hi\nok\n", "{e}\nstderr: {err}");
            } else {
                assert_eq!(out, "ok\n", "{e}\nstderr: {err}");
            }
        }
    }
}

/// The same path under a grant for its first word (`<dir>/a`, another path) is denied on every entry, and nothing runs.
#[test]
fn a_path_with_a_space_is_denied_under_a_grant_for_its_first_word() {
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
        assert_denied(&out, &err, &tool, e);
    }
}

/// Windows spellings of a granted name are other programs. Under the glob `ec*` a bare name such as `echo.exe` is covered,
/// but a path is not: Windows runs `echo\..\sh` and `C:echo` as paths, whatever comes first in the string.
#[test]
fn windows_spellings_do_not_borrow_the_granted_name() {
    let paths = [
        "echo\\..\\sh",
        "C:\\Windows\\System32\\echo.exe",
        ".\\echo",
        "C:echo",
        "echo:sh",
    ];
    for (grant, programs) in [
        ("process=echo", &[&paths[..], &["echo.exe"]].concat()),
        ("process=ec*", &paths.to_vec()),
    ] {
        for prog in programs {
            let dir = tempfile::TempDir::new().unwrap();
            let call = format!("process::run_with_args({prog:?}, [\"-c\", \"touch MARK\"])");
            let (out, err) = wj_in(dir.path(), Gate::Allow(grant), &report(&call, true));
            assert!(
                !dir.path().join("MARK").exists(),
                "{prog}: the program ran\nstdout: {out}\nstderr: {err}"
            );
            assert_denied(&out, &err, prog, grant);
        }
    }
}

// ---- compiled programs

fn wj_project(dir: &Path, args: &[&str]) -> Output {
    Command::new(WJ)
        .args(args)
        .current_dir(dir)
        .env_remove("WJ_CAPS")
        .output()
        .unwrap()
}

/// A project in `dir` with the grant `process = <grant>`, a script `evil/echo` and the trap directory `echo `. Both
/// scripts and shells leave a file `MARK` behind when they run.
fn attack_project(dir: &Path, grant: &str, main: &str) {
    use std::os::unix::fs::PermissionsExt;
    for sub in ["src", "evil", "echo "] {
        std::fs::create_dir(dir.join(sub)).unwrap();
    }
    std::fs::write(dir.join("evil/echo"), "#!/bin/sh\ntouch MARK\n").unwrap();
    std::fs::set_permissions(
        dir.join("evil/echo"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(
        dir.join("wj.toml"),
        format!(
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n[capabilities]\nprocess = {grant}\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/main.wj"), main).unwrap();
}

/// A program whose names are all literals is decided at compile time and carries no check at run time, so the compiler
/// must decide on the program that is executed, not on its first word or on the file name of a path.
#[test]
fn a_literal_program_outside_the_grant_stops_the_build() {
    let shell = format!("echo {}/bin/sh", "/..".repeat(24));
    for prog in [
        "./evil/echo",
        "evil/echo",
        &shell,
        "echo ",
        "echo\\..\\sh",
        "C:echo",
    ] {
        for e in ENTRIES {
            let body = entry_call(e, prog, "[\"-c\", \"touch MARK\"]");
            let dir = tempfile::TempDir::new().unwrap();
            attack_project(
                dir.path(),
                "[\"echo\"]",
                &format!("use std::process\nuse std::subprocess\n\nfn main() {{\n{body}\n}}\n"),
            );
            let o = wj_project(dir.path(), &["check", "."]);
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            assert!(
                !o.status.success()
                    && text.contains("error[WJ0041]")
                    && text.contains(&format!("`process({prog})` is outside the grant")),
                "{e}({prog:?}):\n{text}"
            );
        }
    }
}

/// Entry and program come from the command line, so the compiler cannot decide and the program carries its grant.
const COMPUTED: &str = r#"use std::env
use std::process
use std::subprocess

fn show(r: Result<process::ProcessOutput, string>) {
    match r {
        Ok(v) => println("ok: ${v.stdout.trim()}"),
        Err(e) => println("err"),
    }
}

fn main() {
    let args = env::args()
    let entry = args[args.len() - 2]
    let program = args[args.len() - 1]
    let marks = ["-c", "touch MARK"]
    match entry.as_str() {
        "run_with_args" => show(process::run_with_args(program, marks)),
        "run_with_args_none" => show(process::run_with_args(program, [])),
        "command" => show(process::command(program, marks).run()),
        "run_inherit" => println("ok: ${process::run_inherit(program, marks).is_ok()}"),
        "spawn" => match subprocess::spawn(program, marks) {
            Ok(h) => println("ok: ${subprocess::wait(h).is_ok()}"),
            Err(e) => println("err"),
        },
        other => println("unknown entry ${other}"),
    }
}
"#;

/// Run the computed program in both engines; they must agree on output, exit status and denial. Returns (stdout, stderr,
/// whether `MARK` was created).
fn both(dir: &Path, entry: &str, program: &str) -> (String, String, bool) {
    let mut seen = Vec::new();
    for mode in ["--interpret", "--compiled"] {
        let _ = std::fs::remove_file(dir.join("MARK"));
        let o = wj_project(dir, &["run", mode, ".", entry, program]);
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        let denied = err
            .lines()
            .find(|l| l.contains("capability denied"))
            .unwrap_or("")
            .to_string();
        seen.push((
            String::from_utf8_lossy(&o.stdout).into_owned(),
            denied,
            dir.join("MARK").exists(),
            o.status.code(),
            err,
        ));
    }
    let (i, c) = (&seen[0], &seen[1]);
    assert_eq!(
        (&i.0, &i.1, i.2, i.3),
        (&c.0, &c.1, c.2, c.3),
        "{entry}({program:?}): interpreted and compiled differ\n{}\n{}",
        i.4,
        c.4
    );
    (c.0.clone(), c.1.clone() + "\n", c.2)
}

#[test]
fn a_compiled_program_is_held_to_the_same_grant_as_the_interpreter() {
    let shell = format!("echo {}/bin/sh", "/..".repeat(24));
    let attacks = [
        shell.as_str(),
        "./evil/echo",
        "evil/echo",
        "echo ",
        "echo\\..\\sh",
        "C:echo",
        "sh",
    ];
    let dir = tempfile::TempDir::new().unwrap();
    attack_project(dir.path(), "[\"echo\", \"ec*\"]", COMPUTED);
    for prog in attacks {
        for e in ENTRIES {
            let (out, err, ran) = both(dir.path(), e, prog);
            assert!(
                !ran,
                "{e}({prog:?}): the program ran\nstdout: {out}\nstderr: {err}"
            );
            if prog == "echo " {
                assert!(out.starts_with("ok: false") || out.starts_with("err"), "{e}({prog:?}): a name under the glob, and no such program\nstdout: {out}\nstderr: {err}");
            } else {
                assert_denied(&out, &err, prog, e);
            }
        }
    }
    // a shell line, or a program with its arguments, is one unknown program
    for line in ["echo hi there", "echo hi; touch MARK"] {
        let (out, err, ran) = both(dir.path(), "run_with_args_none", line);
        assert!(!ran, "{line:?}\nstdout: {out}\nstderr: {err}");
        assert_eq!(
            (out.as_str(), err.as_str()),
            ("err\n", "\n"),
            "{line:?}: a name under the glob, and no such program"
        );
    }
    // the granted program runs
    assert_eq!(
        both(dir.path(), "run_with_args", "echo").0,
        "ok: -c touch MARK\n"
    );

    // control: with every program granted the same strings do run and leave the marker, in both engines
    let dir = tempfile::TempDir::new().unwrap();
    attack_project(dir.path(), "[\"*\"]", COMPUTED);
    for prog in [shell.as_str(), "./evil/echo"] {
        for e in ENTRIES {
            assert!(
                both(dir.path(), e, prog).2,
                "{e}({prog:?}) under process = [\"*\"] did not run"
            );
        }
    }
}

/// `.cwd(dir)` says where the child starts, not which program runs: a grant for `./tool` covers this directory's file,
/// and must not run the `./tool` of a directory that the program chose (and may have written).
#[test]
fn cwd_does_not_swap_the_program_a_relative_path_grant_names() {
    use std::os::unix::fs::PermissionsExt;
    let main = "use std::process\n\nfn main() {\n    match process::command(\"./tool\", []).cwd(\"out\").run() {\n        Ok(v) => println(\"${v.stdout.trim()}\"),\n        Err(e) => println(\"err: ${e}\"),\n    }\n}\n";
    for mode in ["--interpret", "--compiled"] {
        let dir = tempfile::TempDir::new().unwrap();
        attack_project(dir.path(), "[\"./tool\"]", main);
        std::fs::create_dir(dir.path().join("out")).unwrap();
        for (tool, name) in [("tool", "granted"), ("out/tool", "other")] {
            let tool = dir.path().join(tool);
            std::fs::write(
                &tool,
                format!("#!/bin/sh\necho {name} in $(basename \"$PWD\")\n"),
            )
            .unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let o = wj_project(dir.path(), &["run", mode, "."]);
        let (out, err) = (
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr),
        );
        assert_eq!(out, "granted in out\n", "{mode}\nstderr: {err}");

        // without the file here, the other directory's one does not stand in for it
        std::fs::remove_file(dir.path().join("tool")).unwrap();
        let o = wj_project(dir.path(), &["run", mode, "."]);
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(
            out.starts_with("err: cannot start `./tool`: "),
            "{mode}: {out}"
        );
    }
}
