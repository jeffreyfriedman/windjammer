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

//! Interpreter/compiled divergence: `@derive(PartialOrd, Ord, Eq, Hash)` on an enum was dropped by the parser, so
//! `Level::Low < Level::High` ran interpreted (true) but the generated Rust failed with E0369. The enum's explicit
//! derives must reach the emitted `#[derive(..)]`, next to the inferred ones.

#[path = "common/test_utils.rs"]
mod test_utils;

#[test]
fn enum_explicit_derives_reach_the_rust_derive_line() {
    let source = r#"
@derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)
enum Level { Low, High }

fn main() {
    println("${Level::Low < Level::High}")
}
"#;
    let rust = test_utils::compile_single(source);
    let derive_line = rust
        .lines()
        .find(|l| l.starts_with("#[derive("))
        .unwrap_or_else(|| panic!("no derive line in:\n{rust}"));
    for t in ["PartialOrd", "Ord", "Eq", "Hash", "PartialEq", "Copy", "Clone"] {
        assert!(derive_line.contains(t), "`{t}` missing from `{derive_line}`\n{rust}");
    }
}

#[test]
fn enum_without_derive_keeps_the_inferred_set() {
    let source = r#"
enum Level { Low, High }

fn main() {
    println("${Level::Low == Level::High}")
}
"#;
    let rust = test_utils::compile_single(source);
    assert!(rust.contains("#[derive(Clone, Debug, PartialEq, Copy)]"), "{rust}");
}
