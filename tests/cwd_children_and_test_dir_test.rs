//! Working directory rules for spawned processes and `wj test`:
//!
//! 1. `fs::set_current_dir` moves the program's directory; a process started afterwards (`process::run_with_args`)
//!    starts there, interpreted and compiled alike. `process::run_in_dir(dir, program, args)` starts one in `dir`
//!    without moving the program's own directory.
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

/// The program prints where its children start: after `set_current_dir("sub")`, with `run_in_dir("..")`, and a
/// relative write that must land in `sub`.
const CHILD_PROGRAM: &str = r#"use std::fs
use std::process

fn main() {
    match fs::set_current_dir("sub") {
        Ok(_) => {},
        Err(e) => println("chdir failed: ${e}"),
    }
    match process::run_with_args("pwd", ["-P"]) {
        Ok(out) => println("child=${out.trim()}"),
        Err(e) => println("child failed: ${e}"),
    }
    match process::run_in_dir("..", "pwd", ["-P"]) {
        Ok(out) => println("in_dir=${out.trim()}"),
        Err(e) => println("in_dir failed: ${e}"),
    }
    match process::run_with_args("pwd", ["-P"]) {
        Ok(out) => println("after=${out.trim()}"),
        Err(e) => println("after failed: ${e}"),
    }
    let _ = fs::write("made.txt", "hi")
    println("made_in_sub=${fs::exists("made.txt")}")
}
"#;

fn run_child_program(interpret: bool) -> (String, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = canon(tmp.path());
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("prog.wj"), CHILD_PROGRAM).unwrap();
    let mut cmd = Command::new(WJ);
    cmd.arg("run");
    if interpret {
        cmd.arg("--interpret");
    }
    let o = cmd
        .args(["--allow", "env.write=cwd", "--allow", "process=pwd"])
        .arg(root.join("prog.wj"))
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(o.status.success(), "wj run failed:\n{}", text(&o));
    let stdout = String::from_utf8_lossy(&o.stdout).to_string();
    // the file the program wrote must be in `sub`, never beside the program
    assert!(root.join("sub/made.txt").exists() && !root.join("made.txt").exists(), "relative write went to the wrong directory:\n{stdout}");
    (stdout, root)
}

fn expected_child_output(root: &Path) -> String {
    let sub = root.join("sub");
    format!("child={}\nin_dir={}\nafter={}\nmade_in_sub=true\n", sub.display(), root.display(), sub.display())
}

#[test]
fn interpreted_children_start_in_the_directory_set_by_set_current_dir() {
    let (out, root) = run_child_program(true);
    assert_eq!(out, expected_child_output(&root));
}

#[test]
fn compiled_children_start_in_the_directory_set_by_set_current_dir() {
    let (out, root) = run_child_program(false);
    assert_eq!(out, expected_child_output(&root));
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
        assert_eq!(String::from_utf8_lossy(&o.stdout), format!("cwd={}\n", here.display()), "interpret={interpret}");
    }
}
