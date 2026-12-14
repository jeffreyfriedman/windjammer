//! Working directory rules for spawned processes and `wj test`:
//!
//! 1. `fs::set_current_dir` moves the program's directory; a process started afterwards (`process::run_with_args`)
//!    starts there, interpreted and compiled alike. 
//! 2. `wj test <dir>` runs every test with the project directory as its working directory (as cargo does for a
//!    package), interpreted and compiled, whatever directory `wj` was started from. The fs capability scope follows.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn canon(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// The program prints where its children start: after `set_current_dir("sub")` and a
/// relative write that must land in `sub`.
/// A child that prints its own working directory: `pwd -P` on Unix, `cmd /C cd` on Windows (it has no `pwd`).
fn child_program() -> String {
    let (cmd, args) = if cfg!(windows) { ("cmd", "\"/C\", \"cd\"") } else { ("pwd", "\"-P\"") };
    CHILD_PROGRAM.replace("@CMD@", cmd).replace("@ARGS@", args)
}

const CHILD_PROGRAM: &str = r#"use std::fs
use std::process

fn main() {
    match fs::set_current_dir("sub") {
        Ok(_) => {},
        Err(e) => println("chdir failed: ${e}"),
    }
    match process::run_with_args("@CMD@", [@ARGS@]) {
        Ok(out) => println("child=${out.stdout.trim()}"),
        Err(e) => println("child failed: ${e}"),
    }
    match process::run_with_args("@CMD@", [@ARGS@]) {
        Ok(out) => println("after=${out.stdout.trim()}"),
        Err(e) => println("after failed: ${e}"),
    }
    let _ = fs::write("made.txt", "hi")
    println("made_in_sub=${fs::exists("made.txt")}")
}
"#;

/// The temp directory is returned too: it must outlive the comparison, which canonicalizes paths inside it.
fn run_child_program(interpret: bool) -> (String, PathBuf, TempDir) {
    let tmp = TempDir::new().unwrap();
    let root = canon(tmp.path());
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("prog.wj"), child_program()).unwrap();
    let mut cmd = Command::new(WJ);
    cmd.arg("run");
    if interpret {
        cmd.arg("--interpret");
    }
    let o = cmd
        .args(["--allow", "env.write=cwd", "--allow", &format!("process={}", if cfg!(windows) { "cmd" } else { "pwd" })])
        .arg(root.join("prog.wj"))
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(o.status.success(), "wj run failed:\n{}", text(&o));
    let stdout = String::from_utf8_lossy(&o.stdout).to_string();
    // the file the program wrote must be in `sub`, never beside the program
    assert!(root.join("sub/made.txt").exists() && !root.join("made.txt").exists(), "relative write went to the wrong directory:\n{stdout}");
    (stdout, root, tmp)
}

/// Two spellings of one directory are the same directory: compare what the file system says they are (on Windows a
/// canonical path carries a `\\?\` prefix that the child's own report does not).
fn same_dir(reported: &str, expected: &Path) -> bool {
    match fs::canonicalize(Path::new(reported.trim())) {
        Ok(p) => p == canon(expected),
        Err(_) => false,
    }
}

fn assert_child_output(out: &str, root: &Path) {
    let sub = root.join("sub");
    let lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    assert_eq!(lines.len(), 3, "unexpected output:\n{out}");
    for (line, key) in [(lines[0], "child="), (lines[1], "after=")] {
        let dir = line.strip_prefix(key).unwrap_or_else(|| panic!("expected {key}...: {out}"));
        assert!(same_dir(dir, &sub), "{key}{dir} is not {}\n{out}", sub.display());
    }
    assert_eq!(lines[2], "made_in_sub=true", "{out}");
}

#[test]
fn interpreted_children_start_in_the_directory_set_by_set_current_dir() {
    let (out, root, _keep) = run_child_program(true);
    assert_child_output(&out, &root);
}

#[test]
fn compiled_children_start_in_the_directory_set_by_set_current_dir() {
    let (out, root, _keep) = run_child_program(false);
    assert_child_output(&out, &root);
}

/// A project with a data file next to its test, read by a relative path.
fn make_project() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = canon(tmp.path()).join("logic");
    fs::create_dir_all(root.join("data")).unwrap();
    fs::write(root.join("data/hello.txt"), "hi").unwrap();
    fs::write(
        root.join("reads_data_test.wj"),
        "use std::fs\n\n@test\nfn reads_relative_data() {\n    let s = fs::read_to_string(\"data/hello.txt\").expect(\"data file\")\n    assert_eq(s, \"hi\")\n}\n",
    )
    .unwrap();
    (tmp, root)
}

fn wj_test_from_elsewhere(root: &Path, interpret: bool) -> Output {
    let elsewhere = TempDir::new().unwrap();
    let mut cmd = Command::new(WJ);
    cmd.arg("test");
    if interpret {
        cmd.arg("--interpret");
    }
    cmd.arg(root).current_dir(canon(elsewhere.path())).output().unwrap()
}

#[test]
fn interpreted_wj_test_runs_with_the_project_directory_as_cwd() {
    let (_keep, root) = make_project();
    let o = wj_test_from_elsewhere(&root, true);
    assert!(o.status.success(), "wj test --interpret <dir> from another directory failed:\n{}", text(&o));
}

#[test]
fn compiled_wj_test_runs_with_the_project_directory_as_cwd() {
    let (_keep, root) = make_project();
    let o = wj_test_from_elsewhere(&root, false);
    assert!(o.status.success(), "wj test <dir> from another directory failed:\n{}", text(&o));
}

/// The test directory is the project directory (nearest `wj.toml`, else the directory given), not the test file's folder.
#[test]
fn interpreted_wj_test_cwd_is_the_project_root_for_tests_in_a_subdirectory() {
    let tmp = TempDir::new().unwrap();
    let root = canon(tmp.path()).join("logic");
    fs::create_dir_all(root.join("data")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(root.join("wj.toml"), "[package]\nname = \"logic\"\nversion = \"0.1.0\"\n").unwrap();
    fs::write(root.join("data/hello.txt"), "hi").unwrap();
    fs::write(
        root.join("tests/reads_data_test.wj"),
        "use std::fs\n\n@test\nfn reads_relative_data() {\n    let s = fs::read_to_string(\"data/hello.txt\").expect(\"data file\")\n    assert_eq(s, \"hi\")\n}\n",
    )
    .unwrap();
    let o = wj_test_from_elsewhere(&root, true);
    assert!(o.status.success(), "wj test --interpret from another directory failed:\n{}", text(&o));
}

/// `wj run` keeps the caller's directory (as `cargo run` does), interpreted and compiled: the rule differs from `wj test`
/// on purpose, and is the same in both engines.
#[test]
fn wj_run_keeps_the_callers_directory_in_both_engines() {
    let tmp = TempDir::new().unwrap();
    let project = canon(tmp.path()).join("app");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("main.wj"), "use std::fs\n\nfn main() {\n    println(\"cwd=${fs::current_dir().expect(\"cwd\")}\")\n}\n").unwrap();
    let elsewhere = TempDir::new().unwrap();
    let here = canon(elsewhere.path());
    for interpret in [true, false] {
        let mut cmd = Command::new(WJ);
        cmd.arg("run");
        if interpret {
            cmd.arg("--interpret");
        }
        let o = cmd.arg(&project).current_dir(&here).output().unwrap();
        assert!(o.status.success(), "wj run (interpret={interpret}) failed:\n{}", text(&o));
        let stdout = String::from_utf8_lossy(&o.stdout).to_string();
        let reported = stdout.trim_end().strip_prefix("cwd=").unwrap_or_else(|| panic!("interpret={interpret}: {stdout}"));
        assert!(same_dir(reported, &here), "interpret={interpret}: cwd {reported} is not {}", here.display());
    }
}
