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

//! `(self.f)(self.items[0])` where `f` is a stored `fn(Item) -> int`: the formal takes the element by value, so the
//! call passes an owned element (a clone), not `&self.items[0]`.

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

const ITEM: &str = "pub struct Item {
    pub name: string,
    pub n: int,
}
";

#[test]
fn an_indexed_element_passed_to_a_stored_callable_is_owned() {
    let rs = generated(&format!(
        "{ITEM}
pub struct H {{
    pub f: fn(Item) -> int,
    pub items: Vec<Item>,
}}

impl H {{
    pub fn first(self) -> int {{
        (self.f)(self.items[0])
    }}
}}
"
    ));
    assert!(
        rs.contains("(self.f)((&self.items[0]).clone())"),
        "element was not passed as an owned clone:\n{rs}"
    );
    assert!(!rs.contains("(self.f)(&self.items[0])"), "element was borrowed:\n{rs}");
}

#[test]
fn a_stored_callable_over_a_string_keeps_the_borrow() {
    let rs = generated(
        "pub struct H {
    pub f: fn(string) -> int,
    pub items: Vec<string>,
}

impl H {
    pub fn first(self) -> int {
        (self.f)(self.items[0])
    }
}
",
    );
    assert!(rs.contains("(self.f)(&self.items[0])"), "string borrow changed:\n{rs}");
}

#[test]
fn a_stored_callable_over_a_copy_element_passes_it_by_value() {
    let rs = generated(
        "pub struct H {
    pub f: fn(int) -> int,
    pub xs: Vec<int>,
}

impl H {
    pub fn first(self) -> int {
        (self.f)(self.xs[0])
    }
}
",
    );
    assert!(rs.contains("(self.f)(self.xs[0])"), "Copy element changed:\n{rs}");
    assert!(!rs.contains("(self.f)(&self.xs[0])"), "Copy element was borrowed:\n{rs}");
}

#[test]
fn a_boxed_callable_takes_an_indexed_element_as_an_owned_clone() {
    let rs = generated(&format!(
        "{ITEM}
pub struct H {{
    pub f: Box<dyn Fn(Item) -> int>,
    pub items: Vec<Item>,
}}

impl H {{
    pub fn first(self) -> int {{
        (self.f)(self.items[0])
    }}
}}
"
    ));
    assert!(
        rs.contains("(self.f)((&self.items[0]).clone())"),
        "element was not passed as an owned clone:\n{rs}"
    );
}
