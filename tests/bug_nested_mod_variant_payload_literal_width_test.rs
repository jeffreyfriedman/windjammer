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

//! NUM-FIELD-DECLARED for an enum declared in a nested `mod shapes { .. }` block: a literal passed to its tuple
//! variant without a type annotation on the binding (`let t = Token::Num(9)` after `use shapes::Token`, or
//! `shapes::Token::Num(9)`) has the variant's declared payload width. The variant payloads of nested modules were
//! not registered, so the literal took the `int` default `9_i32` against an `i64` payload (E0308), while the
//! annotated `let t: Token = Token::Num(9)` already worked.
use std::fs;
use std::process::Command;
use tempfile::TempDir;

const SRC: &str = r#"mod shapes {
    pub enum Token {
        Num(int),
        Small(u8),
        Word(string),
    }

    pub fn inside() -> bool {
        let t = Token::Num(3)
        match t {
            Token::Num(_) => true,
            _ => false,
        }
    }
}

use shapes::Token

fn imported() {
    let t = Token::Num(9)
    match t {
        Token::Num(n) => println("${n}"),
        _ => {},
    }
}

fn unused() {
    let t = Token::Num(8)
}

fn qualified() {
    let t = shapes::Token::Num(7)
    match t {
        shapes::Token::Num(n) => println("${n}"),
        _ => {},
    }
}

fn narrow() -> bool {
    let s = Token::Small(5)
    match s {
        Token::Small(_) => true,
        _ => false,
    }
}

fn annotated() -> bool {
    let t: Token = Token::Num(4)
    match t {
        Token::Num(_) => true,
        _ => false,
    }
}

fn main() {
    imported()
    qualified()
    unused()
    println("${narrow()} ${annotated()} ${shapes::inside()}")
}
"#;

#[test]
fn nested_mod_variant_payload_literal_takes_the_declared_width() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("main.wj");
    fs::write(&src, SRC).unwrap();
    let out = tmp.path().join("build");
    let build = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            src.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("wj build");
    assert!(
        build.status.success(),
        "wj build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let generated = fs::read_to_string(out.join("main.rs")).expect("main.rs");
    for (literal, expected) in [
        ("Token::Num(9", "Token::Num(9_i64)"),
        ("Token::Num(8", "Token::Num(8_i64)"),
        ("Token::Num(7", "Token::Num(7_i64)"),
        ("Token::Small(5", "Token::Small(5_u8)"),
        ("Token::Num(4", "Token::Num(4_i64)"),
        ("Token::Num(3", "Token::Num(3_i64)"),
    ] {
        let line = generated
            .lines()
            .find(|l| l.contains(literal))
            .unwrap_or_else(|| panic!("no `{literal}` in:\n{generated}"));
        assert!(
            line.contains(expected),
            "payload literal takes the declared width: expected `{expected}`, got `{}`\n{generated}",
            line.trim()
        );
    }
    assert!(
        !generated.contains("_i32"),
        "no payload literal falls back to i32:\n{generated}"
    );
}

const TWO_MODULES: &str = r#"mod wide {
    pub enum Token {
        Num(i64),
    }
}

mod narrow {
    pub enum Token {
        Num(u8),
    }
}

fn main() {
    let a = wide::Token::Num(1)
    let b = narrow::Token::Num(2)
}
"#;

/// Two nested modules declare a `Token::Num` of different widths: each qualified path takes its own module's width.
#[test]
fn same_named_variants_in_two_nested_mods_take_their_own_widths() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("main.wj");
    fs::write(&src, TWO_MODULES).unwrap();
    let out = tmp.path().join("build");
    let build = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            src.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("wj build");
    assert!(
        build.status.success(),
        "wj build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let generated = fs::read_to_string(out.join("main.rs")).expect("main.rs");
    assert!(generated.contains("wide::Token::Num(1_i64)"), "{generated}");
    assert!(generated.contains("narrow::Token::Num(2_u8)"), "{generated}");
}
