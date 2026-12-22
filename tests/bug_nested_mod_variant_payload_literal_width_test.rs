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
    assert!(
        generated.contains("narrow::Token::Num(2_u8)"),
        "{generated}"
    );
}

fn emitted(src_text: &str) -> String {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("main.wj");
    fs::write(&src, src_text).unwrap();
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
    fs::read_to_string(out.join("main.rs")).expect("main.rs")
}

/// Two modules declare `Token::Num` (i64 and u8); `use wide::Token` picks the first by the enum's imported path, so a
/// bare `Token::Num(1)` takes `i64`. A suffix lookup (`..::Token::Num`) cannot tell the two apart and gives `i32`.
#[test]
fn imported_enum_picks_its_own_modules_payload_width() {
    let generated = emitted(
        r#"mod wide {
    pub enum Token {
        Num(i64),
    }
}

mod narrow {
    pub enum Token {
        Num(u8),
    }
}

use wide::Token

fn main() {
    let a = Token::Num(1)
}
"#,
    );
    assert!(generated.contains("Token::Num(1_i64)"), "{generated}");
    assert!(!generated.contains("_i32"), "{generated}");
}

/// A top-level `Token { Num(u8) }` and a `mod shapes` `Token { Num(i64) }`: inside `shapes`, `Token` is the module's own.
#[test]
fn module_enum_shadows_a_top_level_enum_of_the_same_name() {
    let generated = emitted(
        r#"enum Token {
    Num(u8),
}

mod shapes {
    pub enum Token {
        Num(i64),
    }

    pub fn inside() -> Token {
        Token::Num(3)
    }
}

fn top() -> Token {
    Token::Num(4)
}

fn main() {
    top()
    shapes::inside()
}
"#,
    );
    assert!(generated.contains("Token::Num(3_i64)"), "{generated}");
    assert!(generated.contains("Token::Num(4_u8)"), "{generated}");
}

/// `use wide::Token` at the top of the file and a `Token { Num(u8) }` of `mod narrow`'s own: inside `narrow`, `Token`
/// is the module's own enum (the top-level import is not in scope there), so `Token::Num(2)` takes `u8`, while the
/// top-level `Token::Num(1)` takes the imported `i64`. Preferring the import inside the module gave `2_i64` (E0308).
#[test]
fn module_enum_wins_over_a_top_level_import_inside_its_module() {
    let generated = emitted(
        r#"mod wide {
    pub enum Token {
        Num(i64),
    }
}

mod narrow {
    pub enum Token {
        Num(u8),
    }

    pub fn inside() -> Token {
        Token::Num(2)
    }
}

use wide::Token

fn main() {
    let a = Token::Num(1)
    narrow::inside()
}
"#,
    );
    assert!(generated.contains("Token::Num(2_u8)"), "{generated}");
    assert!(generated.contains("Token::Num(1_i64)"), "{generated}");
}
