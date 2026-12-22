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

//! `f().skip(1).collect()` where `f()` returns a collection: codegen lowers it to `f().iter().skip(1)`, whose items
//! are `&T`, so collecting into an owned `Vec<T>` needs the owned adapter (`.map(|s| s.to_string())`, `.copied()`,
//! `.cloned()`), exactly as for a local (`v.skip(1).collect()`). Without it rustc rejects `Vec<String>` built from
//! `&String` items (E0277). `env::args().skip(1).collect()` is this shape.

#[path = "common/test_utils.rs"]
mod test_utils;

use std::path::Path;
use std::process::Command;

const CASES: &[(&str, &str, &str)] = &[
    (
        "skip on a call returning Vec<string>",
        r#"fn names() -> Vec<string> { ["a", "bb", "ccc"] }
fn main() {
    let rest: Vec<string> = names().skip(1).collect()
    println("${rest.len()} ${rest[0]}")
}
"#,
        "2 bb",
    ),
    (
        "take on a call returning Vec<string>",
        r#"fn names() -> Vec<string> { ["a", "bb", "ccc"] }
fn main() {
    let first: Vec<string> = names().take(2).collect()
    println("${first.len()} ${first[1]}")
}
"#,
        "2 bb",
    ),
    (
        "filter on a call returning Vec<string>",
        r#"fn names() -> Vec<string> { ["a", "bb", "ccc"] }
fn main() {
    let long: Vec<string> = names().filter(|s| s.len() > 1).collect()
    println("${long.len()} ${long[0]}")
}
"#,
        "2 bb",
    ),
    (
        "skip on a call returning Vec<int>",
        r#"fn nums() -> Vec<int> { [1, 2, 3] }
fn main() {
    let rest: Vec<int> = nums().skip(1).collect()
    println("${rest.len()} ${rest[0]}")
}
"#,
        "2 2",
    ),
    (
        "skip on a call with an argument, returned from a function",
        r#"fn words(n: int) -> Vec<string> {
    let mut v: Vec<string> = Vec::new()
    for i in 0..n { v.push("w${i}") }
    v
}
fn tail(n: int) -> Vec<string> { words(n).skip(1).collect() }
fn main() {
    let t = tail(3)
    println("${t.len()} ${t[1]}")
}
"#,
        "2 w2",
    ),
];

fn run(cmd: &mut Command) -> (bool, String) {
    let out = cmd.output().expect("spawn");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr))
}

fn compiled(dir: &Path) -> Result<String, String> {
    let out_dir = dir.join("out");
    let (ok, out) = run(Command::new(test_utils::wj_binary()).args(["build", "main.wj", "-o", "out", "--no-cargo"]).current_dir(dir));
    if !ok {
        return Err(format!("wj build failed:\n{out}"));
    }
    let rs = std::fs::read_to_string(out_dir.join("main.rs")).expect("generated main.rs");
    let (ok, diag) = run(Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(dir.join("prog")).arg(out_dir.join("main.rs")));
    if !ok {
        return Err(format!("rustc rejected the generated Rust:\n{diag}\n{rs}"));
    }
    let (ok, stdout) = run(&mut Command::new(dir.join("prog")));
    if !ok {
        return Err(format!("compiled program failed:\n{stdout}\n{rs}"));
    }
    Ok(stdout.trim().to_string())
}

#[test]
fn adapter_on_call_result_collects_owned_items() {
    let mut failures = Vec::new();
    for (name, src, want) in CASES {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.wj"), src).unwrap();
        match compiled(dir.path()) {
            Ok(got) if got == *want => {}
            Ok(got) => failures.push(format!("[{name}] got {got:?}, want {want:?}")),
            Err(e) => failures.push(format!("[{name}] {e}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// The standard-library shape that surfaced the bug: `env::args()` returns a `Vec<string>` from the runtime, so its
/// collected tail must not be built from `&String` items.
#[test]
fn env_args_skip_collect_does_not_collect_references() {
    let src = r#"use std::env

fn main() {
    let args: Vec<string> = env::args().skip(1).collect()
    println("args: ${args.len()}")
}
"#;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.wj"), src).unwrap();
    let (ok, out) = run(Command::new(test_utils::wj_binary()).args(["build", "main.wj", "-o", "out", "--no-cargo"]).current_dir(dir.path()));
    assert!(ok, "wj build failed:\n{out}");
    let rs = std::fs::read_to_string(dir.path().join("out").join("main.rs")).expect("generated main.rs");
    let line = rs.lines().find(|l| l.contains("env::args()")).expect("env::args() call in the generated Rust");
    // items of `.iter()` are `&String`: collecting them into `Vec<String>` needs an owning adapter before `collect`
    if line.contains(".iter()") {
        let owned = [".map(|s| s.to_string())", ".cloned()"].iter().any(|a| line.contains(a));
        assert!(owned, "collects `&String` items into `Vec<String>` (E0277):\n{rs}");
    }
}
