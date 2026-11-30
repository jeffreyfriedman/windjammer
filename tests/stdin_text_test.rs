//! `wj run --stdin-text '<text>'`: C-style escapes give the program its stdin; interpreted, compiled and
//! `--stdin-file` runs of the same bytes print the same output, and agent mode still ends with `exit status: N`.

use std::fs;
use std::process::{Command, Output};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const PROG: &str = "use std::fs\n\nfn main() {\n    let text = fs::read_to_string(\"/dev/stdin\").unwrap_or(\"\")\n    for line in text.lines() {\n        println(\"[${line}]\")\n    }\n    println(\"bytes ${text.len()}\")\n}\n";

/// Lines, a spreadsheet formula, a tab, a quote, a backslash, an octal `=`, UTF-8.
const TEXT: &str = r#"alpha\n\x3dA2*3\nt\tab \"q\" \\ \75B\n\u{e9}\n"#;

fn run(d: &TempDir, args: &[&str], agent: bool) -> Output {
    let mut c = Command::new(WJ);
    c.args(args).current_dir(d.path()).env_remove("WJ_ERROR_FORMAT").env_remove("WJ_PROGRESS").env_remove("WJ_AGENT");
    if agent {
        c.env("WJ_AGENT", "1");
    }
    c.output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn interpreted_compiled_and_stdin_file_agree() {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("main.wj"), PROG).unwrap();
    let bytes = "alpha\n=A2*3\nt\tab \"q\" \\ =B\n\u{e9}\n";
    fs::write(d.path().join("in.txt"), bytes).unwrap();

    let want = run(&d, &["run", "--interpret", "--stdin-file", "in.txt", "main.wj"], false);
    assert!(want.status.success(), "{}", String::from_utf8_lossy(&want.stderr));
    assert!(out(&want).contains("[=A2*3]") && out(&want).contains("[\u{e9}]"), "{}", out(&want));

    let interp = run(&d, &["run", "--interpret", "--stdin-text", TEXT, "main.wj"], false);
    assert!(interp.status.success(), "{}", String::from_utf8_lossy(&interp.stderr));
    assert_eq!(out(&interp), out(&want));

    let compiled = run(&d, &["run", "--compiled", "--stdin-text", TEXT, "main.wj"], false);
    assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
    assert_eq!(out(&compiled), out(&want));
}

#[test]
fn agent_mode_still_ends_with_the_exit_status() {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("main.wj"), PROG).unwrap();
    let o = run(&d, &["run", "--interpret", "--stdin-text", r"x\ny", "main.wj"], true);
    let t = out(&o);
    assert!(t.contains("[x]") && t.contains("[y]") && t.trim_end().ends_with("exit status: 0"), "{t}");
}

#[test]
fn bad_escape_and_conflict_are_errors_not_panics() {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("main.wj"), PROG).unwrap();
    let o = run(&d, &["run", "--interpret", "--stdin-text", r"ab\q", "main.wj"], false);
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(o.status.code(), Some(2), "{e}");
    assert!(e.contains("unknown escape") && e.contains("byte 2") && !e.contains("panicked"), "{e}");
    let o = run(&d, &["run", "--interpret", "--stdin-text", "a", "--stdin-file", "in.txt", "main.wj"], false);
    assert_eq!(o.status.code(), Some(2));
}

/// Exits 3 on the input `bad`, else prints what it read.
const EXITS: &str = "use std::fs\nuse std::process\n\nfn main() {\n    let text = fs::read_to_string(\"/dev/stdin\") ?? \"\"\n    if text == \"bad\" {\n        process::exit(3)\n    }\n    println(\"got ${text}\")\n}\n";

fn multi_block(n: usize, body: &str, code: i32) -> String {
    format!("=== input {n} ===\n{body}=== input {n}: exit status {code} ===\n")
}

#[test]
fn repeated_stdin_text_runs_once_per_input_interpreted_and_compiled() {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("main.wj"), EXITS).unwrap();
    let want = format!("{}{}=== 2 inputs: exit status 0, 0 ===\n", multi_block(1, "got a\n", 0), multi_block(2, "got b=1\n", 0));
    for mode in ["--interpret", "--compiled"] {
        let o = run(&d, &["run", mode, "--stdin-text", "a", "--stdin-text", r"b\x3d1", "main.wj"], false);
        assert_eq!(o.status.code(), Some(0), "{mode}: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(out(&o), want, "{mode}");
    }
}

#[test]
fn compiled_multi_input_builds_once() {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("main.wj"), EXITS).unwrap();
    // WJ_PROGRESS=1 shows the build banner: one build for three runs
    let o = Command::new(WJ)
        .args(["run", "--compiled", "--stdin-text", "a", "--stdin-text", "b", "--stdin-text", "c", "main.wj"])
        .current_dir(d.path())
        .env_remove("WJ_AGENT")
        .env_remove("WJ_ERROR_FORMAT")
        .env("WJ_PROGRESS", "1")
        .output()
        .unwrap();
    let e = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{e}");
    assert_eq!(e.matches("Running").count(), 1, "one build for every input: {e}");
    assert_eq!(out(&o).matches("=== input").count(), 6, "{}", out(&o));
}

#[test]
fn single_stdin_text_output_has_no_headers() {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("main.wj"), EXITS).unwrap();
    for mode in ["--interpret", "--compiled"] {
        let o = run(&d, &["run", mode, "--stdin-text", "a", "main.wj"], false);
        assert_eq!(o.status.code(), Some(0), "{mode}");
        assert_eq!(out(&o), "got a\n", "{mode}: exactly as before");
    }
}

#[test]
fn a_failing_input_makes_the_set_fail_and_shows_each_status() {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("main.wj"), EXITS).unwrap();
    for mode in ["--interpret", "--compiled"] {
        let o = run(&d, &["run", mode, "--stdin-text", "a", "--stdin-text", "bad", "--stdin-text", "c", "main.wj"], false);
        let t = out(&o);
        assert_eq!(o.status.code(), Some(3), "{mode}: {t}");
        assert!(t.contains(&multi_block(2, "", 3)) && t.contains(&multi_block(3, "got c\n", 0)), "{mode}: later inputs still run: {t}");
        assert!(t.ends_with("=== 3 inputs: exit status 0, 3, 0 ===\n"), "{mode}: {t}");
    }
}

#[test]
fn multi_input_agent_mode_ends_with_one_exit_status() {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("main.wj"), EXITS).unwrap();
    let o = run(&d, &["run", "--interpret", "--stdin-text", "a", "--stdin-text", "bad", "main.wj"], true);
    let t = out(&o);
    assert_eq!(o.status.code(), Some(3), "{t}");
    assert_eq!(t.matches("exit status: ").count(), 1, "the set is wrapped once: {t}");
    assert!(t.contains("=== input 2: exit status 3 ===") && t.trim_end().ends_with("exit status: 3"), "{t}");
}
