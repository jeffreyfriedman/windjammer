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
    feature = "integration_tests",
))]

//! A user type's own `map` method is not the `Option` adapter: a call on a borrowed parameter of that type
//! must not be rewritten to `.as_ref().map(..)`, which would call a method the type does not have.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

/// The Rust a library build of `source` generates (`lib.rs`).
fn generated(source: &str) -> String {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("lib.wj"), source).unwrap();
    let out = tmp.path().join("gen");
    let build = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            src.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
            "--library",
            "--no-cargo",
            "--module-file",
        ])
        .output()
        .expect("wj build");
    assert!(
        build.status.success(),
        "library build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    fs::read_to_string(out.join("lib.rs")).expect("lib.rs")
}

const BAG: &str = "pub struct Bag<T> {
    pub items: Vec<T>,
}

impl<T> Bag<T> {
    pub fn map(self, f: fn(T) -> T) -> Bag<T> {
        let mut out = Vec::new()
        for x in self.items {
            out.push(f(x))
        }
        Bag { items: out }
    }
}

pub fn double(x: int) -> int {
    x * 2
}
";

#[test]
fn a_user_type_with_its_own_map_is_not_rewritten_to_the_option_adapter() {
    let rs = generated(&format!(
        "{BAG}\npub fn run(b: Bag<int>) -> Bag<int> {{\n    b.map(double)\n}}\n"
    ));
    assert!(
        !rs.contains("as_ref().map("),
        "own map was rewritten to the Option adapter:\n{rs}"
    );
    assert!(rs.contains("b.map("), "call missing:\n{rs}");
}

#[test]
fn an_option_parameter_still_uses_the_adapter() {
    let rs = generated(
        "pub fn run(o: Option<int>) -> Option<int> {\n    o.map(|x| x + 1)\n}\n",
    );
    assert!(rs.contains(".map("), "map call missing:\n{rs}");
}

#[test]
fn an_option_of_string_parameter_still_uses_the_as_ref_adapter() {
    let rs = generated(
        "pub fn run(o: Option<string>) -> Option<int> {\n    o.map(|s| s.len())\n}\n",
    );
    assert!(rs.contains("o.as_ref().map("), "Option adapter was lost:\n{rs}");
}
