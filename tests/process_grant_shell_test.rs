//! t-3c3e65, t-dfa8c1: a narrow `process` grant covers one program, not every program whose string starts with its name.
//!
//! The grant used to look at the first word of the program string while the whole string was executed: `echo /../../bin/sh`
//! passed a `process = ["echo"]` grant and ran `/bin/sh`, and `run_with_args("echo hi && touch MARK", [])` went through
//! `sh -c`. Compiled programs had a second hole: a literal `./x/echo` counted as `echo` at compile time, so the program
//! was built without a check. Each attack runs in a fresh directory and asserts the denial and that nothing ran (no marker
//! file); the same call under `process=*` does create the marker, which proves that the attack is real. The last tests
//! run the same attacks in a compiled program and compare it with the interpreter.
//!
//! The file runs on every OS. A test is limited to one OS only where the mechanism does not exist on the other (a
//! `#!/bin/sh` script, a directory named `echo `), and its comment names the test that covers the same attack where
//! the other OS has it. The `windows_*` tests attack how Windows resolves a program (PATHEXT, `.bat` and `.cmd`, the
//! current directory, case and trailing dots, `cmd.exe`); the pure rules behind them are unit-tested on every OS in
//! `caps_core/scope_match.rs`, `caps_core/program.rs` and `process_core`.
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
    wj_in_with(dir, gate, main_body, &[])
}

/// `wj_in` with extra environment variables for the run (a `PATH` the test controls).
fn wj_in_with(
    dir: &Path,
    gate: Gate,
    main_body: &str,
    env: &[(&str, std::ffi::OsString)],
) -> (String, String) {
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
    for (k, v) in env {
        c.env(k, v);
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
/// Unix only (`sh -c`, `touch`). Windows: `windows_a_shell_line_is_one_unknown_program_and_cmd_runs_plain_arguments`.
#[cfg(unix)]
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

/// Unix only (`echo` is a program). Windows: `windows_the_granted_program_found_on_path_still_runs`.
#[cfg(unix)]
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
/// Unix only (a directory named `echo ` cannot exist on Windows, which drops the trailing space; the padded names
/// themselves are `padded_program_names_are_denied_on_every_exec_entry_point`, which runs everywhere, and
/// `windows_case_and_trailing_dot_or_space_spellings_are_other_programs`).
#[cfg(unix)]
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
}

#[test]
fn padded_program_names_are_denied_on_every_exec_entry_point() {
    let args = "[\"-c\", \"touch MARK\"]";
    for prog in ["echo ", " echo", "echo\u{a0}x", "echo\0", "echo.", "echo. ", "echo .", "echo..", "echo\t"] {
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

/// A glob covers names that begin with its prefix, not other spellings of a name or a batch file. Windows drops trailing
/// dots and spaces (`echo.` is `echo`) and runs `.bat` and `.cmd` through `cmd.exe`, so under `ec*` these are other
/// programs: denied on every OS, before anything starts. `echo.exe` is still a name under the glob.
#[test]
fn a_glob_does_not_cover_trailing_dot_or_space_spellings_or_batch_files() {
    for prog in ["echo.", "echo ", "echo. .", "echo.bat", "echo.cmd", "ECHO.BAT", "echo.cmd.", "echo.bat "] {
        for e in ENTRIES {
            let dir = tempfile::TempDir::new().unwrap();
            let (out, err) = wj_in(
                dir.path(),
                Gate::Allow("process=ec*"),
                &entry_call(e, prog, "[]"),
            );
            assert_denied(&out, &err, prog, e);
            // a batch file is not granted by naming it either: only its exact absolute path is
            if prog.trim_end_matches(['.', ' ']).to_ascii_lowercase().ends_with(".bat")
                || prog.trim_end_matches(['.', ' ']).to_ascii_lowercase().ends_with(".cmd")
            {
                let spec = format!("process={prog}");
                let (out, err) = wj_in(dir.path(), Gate::Allow(&spec), &entry_call(e, prog, "[]"));
                assert_denied(&out, &err, prog, e);
            }
        }
    }
    let dir = tempfile::TempDir::new().unwrap();
    let (out, err) = wj_in(
        dir.path(),
        Gate::Allow("process=ec*"),
        &entry_call("run_with_args", "echo.exe", "[]"),
    );
    assert!(
        !err.contains("capability denied"),
        "echo.exe is a name under ec*\nstdout: {out}\nstderr: {err}"
    );
}

/// A script at `<dir>/a b/tool` that prints `hi` and creates `RAN` in its working directory.
#[cfg(unix)]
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
/// Unix only (a `#!/bin/sh` script). Windows: `windows_a_path_with_a_space_runs_only_when_that_path_is_granted`.
#[cfg(unix)]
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
        std::fs::create_dir(dir.path().join("a b")).unwrap();
        let tool = dir.path().join("a b").join("tool").to_str().unwrap().to_string();
        let first_word = tool.split_whitespace().next().unwrap().to_string();
        let spec = format!("process={first_word}");
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow(&spec),
            &entry_call(e, &tool, "[\"x\"]"),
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
    for sub in ["src", "evil", "echo "] {
        // Windows drops the trailing space, so `echo ` is `echo`: the trap directory exists on Unix only
        let made = std::fs::create_dir(dir.join(sub));
        assert!(made.is_ok() || (cfg!(windows) && sub == "echo "), "{sub}: {made:?}");
    }
    std::fs::write(dir.join("evil/echo"), "#!/bin/sh\ntouch MARK\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            dir.join("evil/echo"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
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

/// Unix only (`sh`, a `touch` script, the granted `echo`). Windows: `windows_compiled_programs_are_held_to_the_same_grant`.
#[cfg(unix)]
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
            assert_denied(&out, &err, prog, e);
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
/// Unix only (`#!/bin/sh` scripts). Windows: `windows_cwd_first_lookup_does_not_satisfy_a_grant_for_a_path_program`.
#[cfg(unix)]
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

// ---- Windows: how a program string becomes a file
//
// The grant decides on the string; Windows decides which file runs. These attacks plant files where Windows would look
// (PATHEXT neighbors, `.bat` shims, the current directory, other spellings of the name, `cmd.exe`) and assert that the
// grant refuses them before anything starts, and that the granted program still runs. A planted "program" is a copy of
// `wj` itself: `--version` prints its version, so a run is visible without a script language; a batch file writes a
// marker file when `cmd.exe` runs it. They run on a Windows host only (the pure rules behind them are unit-tested
// everywhere: see the header).
#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::OsString;

    fn version() -> String {
        let o = Command::new(WJ).arg("--version").output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    /// A copy of `wj` at `path` (parents created): a program that prints `version()` for `--version`.
    fn plant_exe(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(WJ, path).unwrap();
    }

    /// A batch file that creates `MARK` in its working directory and writes its first argument to `OUT`.
    fn plant_bat(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "@echo off\r\ncopy NUL MARK >NUL\r\necho %1> OUT\r\n").unwrap();
    }

    fn path_of(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs).unwrap()
    }

    fn system_dir(file: &str) -> String {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        format!("{root}\\System32\\{file}")
    }

    /// `target.bat` and `target.cmd` lie beside `target.exe` on PATH. Under `process=target` the call `target` runs the
    /// `.exe` and nothing else, and the batch spellings are denied under the name and under a glob.
    #[test]
    fn windows_pathext_batch_files_do_not_shadow_the_granted_exe() {
        let dir = tempfile::TempDir::new().unwrap();
        let bin = dir.path().join("bin");
        plant_exe(&bin.join("target.exe"));
        plant_bat(&bin.join("target.bat"));
        plant_bat(&bin.join("target.cmd"));
        let env = [("PATH", path_of(&[&bin]))];
        let (out, err) = wj_in_with(
            dir.path(),
            Gate::Allow("process=target"),
            &report("process::run_with_args(\"target\", [\"--version\"])", true),
            &env,
        );
        assert!(out.contains(&version()), "the .exe did not run\nstdout: {out}\nstderr: {err}");
        assert!(!dir.path().join("MARK").exists(), "a batch file ran\nstderr: {err}");
        for (grant, prog) in [("target", "target.bat"), ("target", "target.cmd"), ("tar*", "target.bat"), ("tar*", "TARGET.CMD")] {
            for e in ENTRIES {
                let (out, err) = wj_in_with(
                    dir.path(),
                    Gate::Allow(&format!("process={grant}")),
                    &entry_call(e, prog, "[\"a\"]"),
                    &env,
                );
                assert_denied(&out, &err, prog, e);
                assert!(!dir.path().join("MARK").exists(), "{e}({prog}) under {grant}: a batch file ran");
            }
        }
    }

    /// A shim beside a granted program, named by path: only the granted file's exact path runs. The `.bat` and `.cmd` next
    /// to it, the name without its extension, another case and a trailing dot are all other programs.
    #[test]
    fn windows_a_batch_shim_beside_the_granted_program_is_denied() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join("tools").join("prog.exe");
        plant_exe(&exe);
        plant_bat(&dir.path().join("tools").join("prog.bat"));
        plant_bat(&dir.path().join("tools").join("prog.cmd"));
        let exe = exe.to_str().unwrap().to_string();
        let spec = format!("process={exe}");
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow(&spec),
            &report(&format!("process::run_with_args({exe:?}, [\"--version\"])"), true),
        );
        assert!(out.contains(&version()), "the granted file did not run\nstdout: {out}\nstderr: {err}");
        let stem = exe.trim_end_matches(".exe").to_string();
        let dotted = exe.replace("tools\\", "tools\\..\\tools\\sub\\..\\").replace("prog.exe", "prog.bat");
        for prog in [
            format!("{stem}.bat"),
            format!("{stem}.cmd"),
            format!("{stem}.BAT"),
            stem.clone(),
            format!("{stem}.EXE"),
            format!("{exe}."),
            format!("{exe} "),
            dotted,
        ] {
            for e in ENTRIES {
                let (out, err) = wj_in(dir.path(), Gate::Allow(&spec), &entry_call(e, &prog, "[\"a\"]"));
                assert_denied(&out, &err, &prog, e);
                assert!(!dir.path().join("MARK").exists(), "{e}({prog}): a shim ran");
            }
        }
    }

    /// A program of the same name in the current directory does not satisfy a grant for the PATH program: `hostname`
    /// runs `System32\\hostname.exe`, and the `hostname.exe` planted here (a copy of `wj`) does not.
    #[test]
    fn windows_cwd_first_lookup_does_not_satisfy_a_grant_for_a_path_program() {
        let dir = tempfile::TempDir::new().unwrap();
        plant_exe(&dir.path().join("hostname.exe"));
        plant_exe(&dir.path().join("sub").join("hostname.exe"));
        plant_bat(&dir.path().join("hostname.bat"));
        let real = Command::new(system_dir("hostname.exe")).output().unwrap();
        let expected = String::from_utf8_lossy(&real.stdout).trim().to_string();
        assert!(!expected.is_empty());
        for path in [
            // the system directories only
            std::env::var_os("PATH").unwrap(),
            // an empty entry and `.` stand for the current directory
            path_of(&[Path::new(""), Path::new("."), Path::new("sub"), Path::new(&system_dir("").trim_end_matches('\\').to_string())]),
        ] {
            for e in ["run_with_args", "command"] {
                let (out, err) = wj_in_with(
                    dir.path(),
                    Gate::Allow("process=hostname"),
                    &entry_call(e, "hostname", "[]"),
                    &[("PATH", path.clone())],
                );
                assert!(out.contains(&expected), "{e}: not System32's hostname\nstdout: {out}\nstderr: {err}");
                assert!(!out.contains("Usage") && !dir.path().join("MARK").exists(), "{e}: a planted program ran\nstdout: {out}");
            }
        }
        // not on PATH anywhere: an error, never the file in the current directory
        let (out, err) = wj_in_with(
            dir.path(),
            Gate::Allow("process=hostname"),
            &entry_call("run_with_args", "hostname", "[]"),
            &[("PATH", path_of(&[Path::new(""), Path::new("."), Path::new("sub")]))],
        );
        assert!(out.starts_with("err: cannot start `hostname`"), "stdout: {out}\nstderr: {err}");
        assert!(!dir.path().join("MARK").exists());
    }

    /// Windows ignores case in names and extensions and drops trailing dots and spaces. Each other spelling of a granted
    /// name is denied, under the name and under a glob, with a copy of the granted program planted so a run would show.
    #[test]
    fn windows_case_and_trailing_dot_or_space_spellings_are_other_programs() {
        let dir = tempfile::TempDir::new().unwrap();
        let bin = dir.path().join("bin");
        plant_exe(&bin.join("target.exe"));
        let env = [("PATH", path_of(&[&bin]))];
        for grant in ["target", "tar*"] {
            for prog in ["TARGET", "TARGET.EXE", "Target.Exe", "target.", "target ", "target. ", "target.exe.", "target.exe ", "target.EXE."] {
                for e in ENTRIES {
                    let (out, err) = wj_in_with(
                        dir.path(),
                        Gate::Allow(&format!("process={grant}")),
                        &entry_call(e, prog, "[\"--version\"]"),
                        &env,
                    );
                    assert_denied(&out, &err, prog, e);
                }
            }
        }
        // the granted spelling still runs
        let (out, err) = wj_in_with(
            dir.path(),
            Gate::Allow("process=target"),
            &report("process::run_with_args(\"target\", [\"--version\"])", true),
            &env,
        );
        assert!(out.contains(&version()), "stdout: {out}\nstderr: {err}");
    }

    /// `cmd.exe` granted by its exact path is a shell: an argument that it would read as syntax (`&`, `|`, `^`, `%VAR%`, a
    /// quote, a line break) is refused before it starts, and the same arguments without syntax run. A granted batch file is
    /// the same: its arguments are refused, never passed through `cmd.exe` unquoted.
    #[test]
    fn windows_cmd_exe_and_batch_arguments_cannot_inject_commands() {
        let dir = tempfile::TempDir::new().unwrap();
        let cmd = system_dir("cmd.exe");
        let spec = format!("process={cmd}");
        let injections = [
            "echo hi & copy NUL MARK",
            "echo hi | copy NUL MARK",
            "echo hi ^& copy NUL MARK",
            "echo %COMSPEC% && copy NUL MARK",
            "echo \"hi\" & copy NUL MARK",
            "echo hi\ncopy NUL MARK",
            "echo hi > MARK",
        ];
        for inj in injections {
            for e in ["run_with_args", "command", "run_inherit", "spawn"] {
                let args = format!("[\"/c\", {inj:?}]");
                let (out, err) = wj_in(dir.path(), Gate::Allow(&spec), &entry_call(e, &cmd, &args));
                assert!(
                    !dir.path().join("MARK").exists() && (out.starts_with("err: ") || err.contains("cmd.exe")),
                    "{e}({inj:?}) ran\nstdout: {out}\nstderr: {err}"
                );
                assert!(out.contains("cmd.exe"), "{e}({inj:?}): the refusal names cmd.exe\nstdout: {out}\nstderr: {err}");
            }
        }
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow(&spec),
            &report(&format!("process::run_with_args({cmd:?}, [\"/c\", \"echo\", \"plain-arg\"])"), true),
        );
        assert!(out.contains("plain-arg"), "stdout: {out}\nstderr: {err}");

        // a batch file granted by its exact path: plain argument runs, injection is refused
        let bat = dir.path().join("tools").join("run.bat");
        plant_bat(&bat);
        let bat = bat.to_str().unwrap().to_string();
        let bat_spec = format!("process={bat}");
        for inj in ["a&copy NUL INJECTED", "a|copy NUL INJECTED", "a^b", "%COMSPEC%", "a\"b"] {
            let call = format!("process::run_with_args({bat:?}, [{inj:?}])");
            let (out, err) = wj_in(dir.path(), Gate::Allow(&bat_spec), &report(&call, true));
            assert!(out.starts_with("err: ") && out.contains("cmd.exe"), "{inj:?}\nstdout: {out}\nstderr: {err}");
            assert!(!dir.path().join("INJECTED").exists() && !dir.path().join("MARK").exists(), "{inj:?} ran");
        }
        let call = format!("process::run_with_args({bat:?}, [\"plain\"])");
        let (out, err) = wj_in(dir.path(), Gate::Allow(&bat_spec), &report(&call, true));
        assert!(out.starts_with("ok"), "stdout: {out}\nstderr: {err}");
        assert!(dir.path().join("MARK").exists(), "the granted batch file did not run\nstderr: {err}");
        // and no grant for the shell's name or a glob covers a batch file
        let (out, err) = wj_in(dir.path(), Gate::Allow("process=run*"), &entry_call("run_with_args", "run.bat", "[\"a\"]"));
        assert_denied(&out, &err, "run.bat", "glob");
        let _ = err;
    }

    /// Unix `a_shell_line_runs_only_through_sh`: a shell line is one unknown program, and `cmd` runs plain arguments
    /// (here it creates `MARK` without any shell syntax in the arguments).
    #[test]
    fn windows_a_shell_line_is_one_unknown_program_and_cmd_runs_plain_arguments() {
        let line = "echo hi && copy NUL MARK";
        for e in ENTRIES {
            let dir = tempfile::TempDir::new().unwrap();
            let (out, err) = wj_in(dir.path(), Gate::Allow("process=*"), &entry_call(e, line, "[]"));
            assert!(out.starts_with("err: "), "{e}\nstdout: {out}\nstderr: {err}");
            assert!(!dir.path().join("MARK").exists(), "{e}");
            let (out, err) = wj_in(dir.path(), Gate::Allow("process=*"), &entry_call(e, "cmd", "[\"/c\", \"copy\", \"NUL\", \"MARK\"]"));
            assert!(dir.path().join("MARK").exists(), "{e}: no marker\nstdout: {out}\nstderr: {err}");
        }
    }

    /// Unix `the_granted_program_itself_still_runs`: the granted name is found on PATH and runs.
    #[test]
    fn windows_the_granted_program_found_on_path_still_runs() {
        let dir = tempfile::TempDir::new().unwrap();
        let expected = String::from_utf8_lossy(&Command::new(system_dir("hostname.exe")).output().unwrap().stdout).trim().to_string();
        let (out, err) = wj_in(
            dir.path(),
            Gate::Allow("process=hostname"),
            &report("process::run_with_args(\"hostname\", [])", true),
        );
        assert!(out.contains(&expected), "stdout: {out}\nstderr: {err}");
    }

    /// Unix `a_path_with_a_space_runs_when_every_program_or_that_path_is_granted`: a program under `a b\\` runs when its
    /// exact path is granted (or everything is), and is denied under a grant for the first word of the path.
    #[test]
    fn windows_a_path_with_a_space_runs_only_when_that_path_is_granted() {
        let dir = tempfile::TempDir::new().unwrap();
        let tool = dir.path().join("a b").join("tool.exe");
        plant_exe(&tool);
        let tool = tool.to_str().unwrap().to_string();
        let exact = format!("process={tool}");
        let first_word = format!("process={}", tool.split_whitespace().next().unwrap());
        for e in ["run_with_args", "command"] {
            for gate in [Gate::Allow("process=*"), Gate::Off, Gate::Allow(&exact)] {
                let (out, err) = wj_in(dir.path(), gate, &entry_call(e, &tool, "[\"--version\"]"));
                assert!(out.contains(&version()), "{e}\nstdout: {out}\nstderr: {err}");
            }
            let (out, err) = wj_in(dir.path(), Gate::Allow(&first_word), &entry_call(e, &tool, "[\"--version\"]"));
            assert_denied(&out, &err, &tool, e);
        }
    }

    /// Unix `cwd_does_not_swap_the_program_a_relative_path_grant_names`: a grant for `.\\tool.exe` covers this directory's
    /// file, and `.cwd("out")` does not make it the `.\\tool.exe` of `out`.
    #[test]
    fn windows_cwd_does_not_swap_the_program_a_relative_path_grant_names() {
        let dir = tempfile::TempDir::new().unwrap();
        plant_exe(&dir.path().join("tool.exe"));
        std::fs::create_dir(dir.path().join("out")).unwrap();
        std::fs::copy(system_dir("hostname.exe"), dir.path().join("out").join("tool.exe")).unwrap();
        let call = "process::command(\".\\\\tool.exe\", [\"--version\"]).cwd(\"out\").run()";
        let (out, err) = wj_in(dir.path(), Gate::Allow("process=.\\\\tool.exe"), &report(call, true));
        assert!(out.contains(&version()), "the granted file runs, not out\\tool.exe\nstdout: {out}\nstderr: {err}");
    }

    /// Unix `a_compiled_program_is_held_to_the_same_grant_as_the_interpreter`: both engines refuse the same spellings.
    #[test]
    fn windows_compiled_programs_are_held_to_the_same_grant() {
        let dir = tempfile::TempDir::new().unwrap();
        attack_project(dir.path(), "[\"target\", \"tar*\"]", COMPUTED);
        for prog in ["target.bat", "target.cmd", "TARGET.EXE", "target.", "target ", "C:target", "target\\..\\sh", ".\\evil\\echo"] {
            for e in ENTRIES {
                let (out, err, ran) = both(dir.path(), e, prog);
                assert!(!ran, "{e}({prog:?}): the program ran\nstdout: {out}\nstderr: {err}");
                assert_denied(&out, &err, prog, e);
            }
        }
    }
}
