#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! `std::fs::append_bytes` (append raw bytes, creating the file) and `std::fs::sync` (fsync a file or directory; a
//! directory is a no-op on Windows): the std forms of the byte-append and durability calls packages declared as
//! `extern fn` before. Each mode is checked against the expected output, then `wj run --compiled` checks that the
//! compiled run prints the same (parity). The paths are relative to the run's directory, so the program is the same on
//! every OS.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const PROGRAM: &str = r#"use std::fs

fn main() {
    let path = "log.bin"
    fs::write_bytes(path, [1, 2]).unwrap()
    fs::append_bytes(path, [3, 255]).unwrap()
    match fs::sync(path) {
        Ok(_) => println("synced file"),
        Err(e) => println("sync failed: ${e}"),
    }
    match fs::sync(".") {
        Ok(_) => println("synced dir"),
        Err(e) => println("dir sync failed: ${e}"),
    }
    let bytes = fs::read(path).unwrap()
    println("${bytes.len()} ${bytes[0]} ${bytes[2]} ${bytes[3]}")
    match fs::sync("missing.bin") {
        Ok(_) => println("missing synced"),
        Err(_) => println("missing refused"),
    }
    fs::append_bytes("fresh.bin", [7]).unwrap()
    println("${fs::read("fresh.bin").unwrap().len()}")
    fs::remove_file("fresh.bin").unwrap()
    fs::remove_file(path).unwrap()
}
"#;

const EXPECTED: &str = "synced file\nsynced dir\n4 1 3 255\nmissing refused\n1\n";

fn run(dir: &Path, args: &[&str]) -> (String, String, i32) {
    fs::write(dir.join("main.wj"), PROGRAM).unwrap();
    let o = Command::new(WJ).args(args).arg("main.wj").current_dir(dir).env_remove("WJ_AGENT").output().unwrap();
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned(), o.status.code().unwrap_or(-1))
}

#[test]
fn append_bytes_and_sync_interpreted() {
    let dir = TempDir::new().unwrap();
    let (out, err, code) = run(dir.path(), &["run", "--interpret"]);
    assert_eq!(out, EXPECTED, "stderr:\n{err}");
    assert_eq!(code, 0, "stderr:\n{err}");
    assert!(!dir.path().join("log.bin").exists() && !dir.path().join("fresh.bin").exists());
}

#[test]
fn append_bytes_and_sync_compiled_match_the_interpreter() {
    let dir = TempDir::new().unwrap();
    let (out, err, code) = run(dir.path(), &["run", "--compiled"]);
    assert_eq!(out, EXPECTED, "the compiled run must print what the interpreter prints; stderr:\n{err}");
    assert!(!dir.path().join("log.bin").exists() && !dir.path().join("fresh.bin").exists());
    assert_eq!(code, 0, "stderr:\n{err}");
}

#[test]
fn append_bytes_and_sync_in_the_simulated_world() {
    let dir = TempDir::new().unwrap();
    let (out, err, code) = run(dir.path(), &["run", "--simulate"]);
    assert_eq!(out, EXPECTED, "stderr:\n{err}");
    assert_eq!(code, 0, "stderr:\n{err}");
    assert!(!dir.path().join("log.bin").exists(), "the simulated world never touches the disk");
}
