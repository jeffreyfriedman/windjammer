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

//! Integer and float casts are decided from the width the literal printer gave each literal and from declared
//! types, never from the spelling of the generated text. A binding whose name ends in `_usize` / `_i32` / `_i64`
//! is just a name: these programs must build and print the same as if it were called `x`.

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

/// An `i32` closure argument printed `1_i32` needs no cast; the printer's width fact says so.
#[test]
fn literal_printed_at_the_formal_width_is_not_recast() {
    let src = r#"
fn main() {
    let k = 10
    let add = |x: i32| x + k
    println("{}", add(1))
    let mul = |a: i32, b: i32| a * b
    println("{}", mul(5, 6))
}
"#;
    assert_eq!(compile_and_run(src).unwrap(), "11\n30\n");
}

/// Names that spell a width suffix (`k_usize`, `count_i32`, `small_i64`) do not change any cast.
#[test]
fn width_suffix_in_a_binding_name_is_only_a_name() {
    let src = r#"
fn halve(n: i32) -> i32 {
    n / 2
}

fn widen(n: i64) -> i64 {
    n * 3
}

fn main() {
    let v = vec![10, 20, 30, 40, 50]
    let k_usize = 2
    println("{}", v[k_usize])
    let start_usize = 1
    let mut total = 0
    for i in start_usize..v.len() {
        total = total + v[i]
    }
    println("{}", total)
    let best_idx_usize: i32 = -3
    let copy = best_idx_usize
    println("{}", halve(copy))
    let count_i32 = 7
    println("{}", widen(count_i32))
    let small_i64: i32 = 9
    println("{}", halve(small_i64))
}
"#;
    assert_eq!(compile_and_run(src).unwrap(), "30\n140\n-1\n21\n4\n");
}
