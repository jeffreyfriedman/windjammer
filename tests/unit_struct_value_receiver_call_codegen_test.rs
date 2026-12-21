#![cfg(not(any(
    feature = "parser_tests",
    feature = "analyzer_tests",
    feature = "codegen_tests",
    feature = "interpreter_tests",
    feature = "conformance_tests",
    feature = "integration_tests",
)))]

//! `Logger.log("abc")` on a unit struct whose `log` takes `self` is a method call on the struct's
//! value: it must emit `Logger.log(..)` (valid Rust), not the path call `Logger::log(..)`, which
//! rustc rejects with E0061. A function without a receiver stays a path call (`Logger::make()`).
//! The decision is by the method's declaration, shared with WJ0213 and the interpreter.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn transpile(source: &str) -> (TempDir, String) {
    let dir = TempDir::new().expect("temp dir");
    let wj_file = dir.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = dir.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wj"))
        .current_dir(dir.path())
        .args(["build"])
        .arg(&wj_file)
        .args(["--target", "rust", "--no-cargo", "--output"])
        .arg(&out_dir)
        .output()
        .expect("run wj");
    assert!(output.status.success(), "wj build failed:\n{}", String::from_utf8_lossy(&output.stderr));
    let rust = fs::read_to_string(out_dir.join("test.rs")).expect("generated Rust");
    (dir, rust)
}

const SRC: &str = r#"
struct Logger;

impl Logger {
    fn log(self, msg: string) {
        println("${msg}")
    }

    fn make() -> Logger {
        Logger
    }
}

fn main() {
    Logger.log("abc")
    let l = Logger::make()
    l.log("def")
}
"#;

#[test]
fn unit_struct_self_method_called_on_the_type_name_is_a_method_call() {
    let (_dir, rust) = transpile(SRC);
    assert!(rust.contains("Logger.log(\"abc\")"), "expected a method call on the unit struct value:\n{rust}");
    assert!(!rust.contains("Logger::log("), "must not emit the path call `Logger::log(..)`:\n{rust}");
}

#[test]
fn associated_function_without_self_stays_a_path_call() {
    let (_dir, rust) = transpile(SRC);
    assert!(rust.contains("Logger::make()"), "associated function must stay `Logger::make()`:\n{rust}");
}

#[test]
fn unit_struct_value_call_output_compiles_with_rustc() {
    let (dir, rust) = transpile(SRC);
    let rs = dir.path().join("out").join("test.rs");
    let out = Command::new("rustc")
        .arg(&rs)
        .args(["--crate-type", "bin", "--edition", "2021", "-o"])
        .arg(dir.path().join("test_bin"))
        .output()
        .expect("run rustc");
    assert!(out.status.success(), "rustc failed:\n{}\n{rust}", String::from_utf8_lossy(&out.stderr));
}

/// A type with fields is not a value: `Point.get(p)` and `Point::get(p)` both keep the path call
/// `Point::get(p)` (valid UFCS). Trunk emits exactly this today (checked with the installed wj).
#[test]
fn non_unit_struct_self_method_keeps_path_call() {
    let src = r#"
struct Point { x: f64 }
impl Point {
    fn get(self) -> f64 { self.x }
}
fn main() {
    let p = Point { x: 1.0 }
    println("${Point.get(p)}")
    println("${Point::get(p)}")
}
"#;
    let (_dir, rust) = transpile(src);
    assert_eq!(rust.matches("Point::get(p)").count(), 2, "both forms must emit the path call:\n{rust}");
    assert!(!rust.contains("Point.get("), "must not emit `Point.get(..)` for a type with fields:\n{rust}");
}
