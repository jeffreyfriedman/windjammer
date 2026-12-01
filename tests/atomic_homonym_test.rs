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

//! The integer width of `AtomicI64::new(0)` / `fetch_add(1, ..)` arguments comes from the declarations in
//! `std/sync/atomic.wj`, not from the type's name: a program that declares its own `AtomicI64` (with an `i32` slot)
//! gets its own declared widths, and builds and runs.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn compile_and_run(src: &str) -> Result<String, String> {
    let dir = TempDir::new().unwrap();
    let f = dir.path().join("test.wj");
    fs::write(&f, src).unwrap();
    let wj = Command::new(WJ)
        .args(["build", "--target", "rust", "--no-cargo"])
        .arg(&f)
        .current_dir(dir.path())
        .output()
        .unwrap();
    if !wj.status.success() {
        return Err(format!("wj build failed: {}{}", String::from_utf8_lossy(&wj.stdout), String::from_utf8_lossy(&wj.stderr)));
    }
    let rs = dir.path().join("build/test.rs");
    let bin = dir.path().join("bin");
    let rustc = Command::new("rustc").arg(&rs).arg("-o").arg(&bin).args(["--edition", "2021"]).output().unwrap();
    if !rustc.status.success() {
        let generated = fs::read_to_string(&rs).unwrap_or_default();
        return Err(format!("rustc failed: {}\n--- generated\n{}", String::from_utf8_lossy(&rustc.stderr), generated));
    }
    let run = Command::new(&bin).output().unwrap();
    Ok(String::from_utf8_lossy(&run.stdout).to_string())
}

#[test]
fn user_type_named_atomic_i64_keeps_its_own_widths() {
    let src = r#"
pub struct AtomicI64 {
    value: i32,
}

impl AtomicI64 {
    pub fn new(v: i32) -> AtomicI64 {
        AtomicI64 { value: v }
    }

    pub fn fetch_add(self, d: i32) -> i32 {
        let old = self.value
        self.value = self.value + d
        old
    }

    pub fn load(self) -> i32 {
        self.value
    }
}

fn main() {
    let mut a = AtomicI64::new(40)
    let old = a.fetch_add(2)
    println("{} {}", old, a.load())
}
"#;
    assert_eq!(compile_and_run(src).unwrap(), "40 42\n");
}
