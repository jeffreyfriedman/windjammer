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
//! The decision is by the declarations, and one rule makes it for the Rust backend and for WJ0213
//! (`resolve::is_unit_value_call`). The interpreter does not use that rule.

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
    assert!(
        output.status.success(),
        "wj build failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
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
    assert!(
        rust.contains("Logger.log(\"abc\")"),
        "expected a method call on the unit struct value:\n{rust}"
    );
    assert!(
        !rust.contains("Logger::log("),
        "must not emit the path call `Logger::log(..)`:\n{rust}"
    );
}

#[test]
fn associated_function_without_self_stays_a_path_call() {
    let (_dir, rust) = transpile(SRC);
    assert!(
        rust.contains("Logger::make()"),
        "associated function must stay `Logger::make()`:\n{rust}"
    );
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
    assert!(
        out.status.success(),
        "rustc failed:\n{}\n{rust}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A type with fields is not a value: `wj check` rejects `Point.get(p)` (WJ0213), and a build without the check
/// emits the path call `Point::get(p)` for both spellings.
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
    assert_eq!(
        rust.matches("Point::get(p)").count(),
        2,
        "both forms must emit the path call:\n{rust}"
    );
    assert!(
        !rust.contains("Point.get("),
        "must not emit `Point.get(..)` for a type with fields:\n{rust}"
    );
}

/// Writes `files`, checks and builds them as one project, and returns (what `wj check` printed, `main.rs`).
fn check_and_build(files: &[(&str, &str)]) -> (String, String) {
    let dir = TempDir::new().expect("temp dir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).unwrap();
    for (name, text) in files {
        fs::write(src.join(name), text).unwrap();
    }
    let wj = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wj"));
        cmd.current_dir(dir.path()).args(args);
        cmd.output().expect("run wj")
    };
    let check = wj(&["check", "src"]);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let said = text(&check.stdout) + &text(&check.stderr);
    let build = wj(&[
        "build",
        "src",
        "--target",
        "rust",
        "--no-cargo",
        "--output",
        "out",
    ]);
    assert!(
        build.status.success(),
        "wj build failed:\n{}",
        text(&build.stderr)
    );
    let rust = fs::read_to_string(dir.path().join("out/main.rs")).expect("generated Rust");
    (said, rust)
}

/// `ty.method(..)` in `main` is a value call for both sides (`wj check` accepts it and the dot is emitted), or for neither
/// (WJ0213, and the path form is emitted).
fn assert_both(is_value: bool, ty: &str, method: &str, files: &[(&str, &str)]) {
    let (said, rust) = check_and_build(files);
    let flagged = said.contains("WJ0213");
    let dotted = rust.contains(&format!("{ty}.{method}("));
    let path = rust.contains(&format!("{ty}::{method}("));
    assert_eq!(
        (flagged, dotted, path),
        (!is_value, is_value, !is_value),
        "{ty}.{method}\n{said}\n{rust}"
    );
}

const LOGGER: &str = "pub struct Logger;\n\nimpl Logger {\n    pub fn log(self, msg: string) {\n        println(\"${msg}\")\n    }\n\n    pub fn make() -> Logger {\n        Logger\n    }\n}\n";

#[test]
fn unit_struct_of_another_module_is_a_value_for_check_and_codegen() {
    let main = "use crate::logger::Logger\n\nfn main() {\n    Logger.log(\"a\")\n}\n";
    assert_both(
        true,
        "Logger",
        "log",
        &[("logger.wj", LOGGER), ("main.wj", main)],
    );
    let main = "use crate::logger::Logger\n\nfn main() {\n    let l = Logger.make()\n    l.log(\"a\")\n}\n";
    assert_both(
        false,
        "Logger",
        "make",
        &[("logger.wj", LOGGER), ("main.wj", main)],
    );
}

/// The file's own `Logger` has a field, so its bare name is no value, whatever another module calls `Logger`.
#[test]
fn the_files_own_declaration_wins_over_another_modules() {
    let main = "struct Logger { n: int }\n\nimpl Logger {\n    fn log(self) -> int {\n        self.n\n    }\n}\n\nfn main() {\n    let l = Logger { n: 1 }\n    println(\"${Logger.log(l)}\")\n}\n";
    assert_both(
        false,
        "Logger",
        "log",
        &[("logger.wj", LOGGER), ("main.wj", main)],
    );
}

#[test]
fn default_trait_method_and_empty_braces_count_like_an_impl_method_and_a_semicolon() {
    let src = "trait Named {\n    fn title(self) -> string {\n        \"none\"\n    }\n}\n\nstruct Tag {}\n\nimpl Named for Tag {}\n\nfn main() {\n    println(\"${Tag.title()}\")\n}\n";
    assert_both(true, "Tag", "title", &[("main.wj", src)]);
}

#[test]
fn enum_variants_undeclared_functions_and_types_with_fields_are_paths_for_both() {
    let variant = "enum Shape {\n    Circle(f64),\n    Dot,\n}\n\nfn main() {\n    let s = Shape.Circle(5.0)\n    match s {\n        Shape::Circle(r) => println(\"${r}\"),\n        Shape::Dot => println(\"dot\"),\n    }\n}\n";
    assert_both(false, "Shape", "Circle", &[("main.wj", variant)]);
    let point = "struct Point { x: int }\n\nimpl Point {\n    fn get(self) -> int {\n        self.x\n    }\n}\n\n";
    let undeclared =
        format!("{point}fn main() {{\n    let p = Point.nope()\n    println(\"${{p}}\")\n}}\n");
    assert_both(false, "Point", "nope", &[("main.wj", &undeclared)]);
    let ufcs = format!("{point}fn main() {{\n    let p = Point {{ x: 1 }}\n    println(\"${{Point.get(p)}}\")\n}}\n");
    assert_both(false, "Point", "get", &[("main.wj", &ufcs)]);
    let unit = format!("{LOGGER}\nfn main() {{\n    Logger.nope()\n}}\n");
    assert_both(false, "Logger", "nope", &[("main.wj", &unit)]);
}
