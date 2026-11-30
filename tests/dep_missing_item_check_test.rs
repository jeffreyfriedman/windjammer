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


//! `wj check` reports an import of an item a Windjammer path dependency does not declare (WJ0006), decided from the
//! dependency's own declarations (src/check/dep_imports.rs).
//!
//! Soundness: the import `wj check` refuses is refused by the compiled build too. Precision: every import a
//! dependency does satisfy (items of every kind, nested modules, re-exports, globs, groups, aliases), and every
//! import `wj check` does not judge (a Rust crate, an undeclared crate, a dependency that does not parse), stays quiet.

use std::fs;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn package(root: &Path, name: &str, deps: &str) {
    write(root, &format!("{name}/wj.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n\n[dependencies]\n{deps}"));
}

/// `lib_a` (items of every kind, a nested module, explicit re-exports, a re-export of its own dependency `base`).
fn workspace(root: &Path) {
    package(root, "base", "");
    write(root, "base/src/mod.wj", "pub fn total(xs: Vec<int>) -> int {\n    xs.len() as int\n}\n");
    package(root, "lib_a", "base = { path = \"../base\" }\n");
    write(
        root,
        "lib_a/src/mod.wj",
        "pub mod shapes\npub use shapes::Circle\npub use shapes::area as circle_area\npub use base::total\n\npub const LIMIT: int = 3\n\npub struct Thing {\n    pub n: int,\n}\n\npub enum Kind {\n    A,\n    B(int),\n}\n\npub trait Named {\n    fn name(&self) -> string\n}\n\npub fn present() -> int {\n    1\n}\n",
    );
    write(root, "lib_a/src/shapes.wj", "pub struct Circle {\n    pub r: int,\n}\n\npub fn area(c: Circle) -> int {\n    c.r * c.r * 3\n}\n\npub fn hidden_helper() -> int {\n    2\n}\n");
}

fn app(root: &Path, deps: &str, source: &str) {
    package(root, "app", deps);
    write(root, "app/src/mod.wj", source);
}

fn check(root: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(WJ).arg("check").args(args).current_dir(root.join("app")).env("NO_COLOR", "1").output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

const LIB_A: &str = "lib_a = { path = \"../lib_a\" }\n";

#[test]
fn an_import_of_an_item_the_dependency_does_not_declare_is_wj0006() {
    let cases = [
        ("a missing item", "use lib_a::present\nuse lib_a::MISSING_SYMBOL\n\npub fn f() -> int {\n    present()\n}\n", "`lib_a::MISSING_SYMBOL`", "declares no `MISSING_SYMBOL`"),
        ("a missing item of a nested module", "use lib_a::shapes::Square\n\npub fn f() -> int {\n    1\n}\n", "`lib_a::shapes::Square`", "declares no `shapes::Square`"),
        ("a missing module", "use lib_a::colors::Red\n\npub fn f() -> int {\n    1\n}\n", "`lib_a::colors::Red`", "declares no `colors`"),
        ("one name of a group", "use lib_a::{present, Absent}\n\npub fn f() -> int {\n    present()\n}\n", "`lib_a::Absent`", "declares no `Absent`"),
        ("a re-export", "pub use lib_a::Gone\n\npub fn f() -> int {\n    1\n}\n", "`lib_a::Gone`", "declares no `Gone`"),
    ];
    for (name, source, path, why) in cases {
        let tmp = tempfile::tempdir().unwrap();
        workspace(tmp.path());
        app(tmp.path(), LIB_A, source);
        let (ok, text) = check(tmp.path(), &["."]);
        assert!(!ok && text.contains("WJ0006") && text.contains(path) && text.contains(why), "[{name}] expected WJ0006 for {path}:\n{text}");
        assert_eq!(text.matches("error[WJ0006]").count(), text.matches("unresolved import").count(), "[{name}] one report per import:\n{text}");
        assert!(text.contains("1 error(s)"), "[{name}] exactly one error:\n{text}");
    }
}

#[test]
fn the_report_names_the_place_and_a_similar_name() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path());
    app(tmp.path(), LIB_A, "use lib_a::presnt\n\npub fn f() -> int {\n    1\n}\n");
    let (ok, text) = check(tmp.path(), &["--json", "."]);
    assert!(!ok, "{text}");
    let report: serde_json::Value = serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
    let d = report["diagnostics"].as_array().unwrap().iter().find(|d| d["code"] == "WJ0006").unwrap_or_else(|| panic!("no WJ0006:\n{text}"));
    let span = &d["primary_span"];
    assert_eq!((span["line_start"].as_u64(), span["col_start"].as_u64()), (Some(1), Some(12)), "the span is the missing name:\n{d:#}");
    assert!(d.to_string().contains("similar name: `present`"), "{d:#}");
}

#[test]
fn imports_the_dependency_satisfies_and_imports_that_are_not_judged_stay_quiet() {
    let rust_crate = "serde = \"1\"\n";
    let cases: Vec<(&str, String, &str)> = vec![
        ("items of every kind", LIB_A.to_string(), "use lib_a::present\nuse lib_a::Thing\nuse lib_a::Kind\nuse lib_a::Named\nuse lib_a::LIMIT\n\npub fn f() -> int {\n    present() + LIMIT\n}\n"),
        ("a nested module and its items", LIB_A.to_string(), "use lib_a::shapes\nuse lib_a::shapes::Circle\nuse lib_a::shapes::area\nuse lib_a::shapes::hidden_helper\n\npub fn f() -> int {\n    area(Circle { r: 1 }) + hidden_helper()\n}\n"),
        ("explicit re-exports, one under a new name", LIB_A.to_string(), "use lib_a::Circle\nuse lib_a::circle_area\n\npub fn f() -> int {\n    circle_area(Circle { r: 1 })\n}\n"),
        ("an item the dependency re-exports from its own dependency", LIB_A.to_string(), "use lib_a::total\n\npub fn f() -> int {\n    total([1, 2])\n}\n"),
        ("a glob, a group and an alias", LIB_A.to_string(), "use lib_a::*\nuse lib_a::shapes::*\nuse lib_a::{Thing, Kind}\nuse lib_a::present as here\n\npub fn f() -> int {\n    here()\n}\n"),
        ("the dependency alone", LIB_A.to_string(), "use lib_a\n\npub fn f() -> int {\n    lib_a::present()\n}\n"),
        ("a Rust crate has no declarations to read (ADR-0026)", rust_crate.to_string(), "use serde::NoSuchThing\n\npub fn f() -> int {\n    1\n}\n"),
        ("an undeclared crate stays accepted", String::new(), "use nonexistent_crate::Thing\n\npub fn f() -> int {\n    1\n}\n"),
    ];
    for (name, deps, source) in cases {
        let tmp = tempfile::tempdir().unwrap();
        workspace(tmp.path());
        app(tmp.path(), &deps, source);
        let (_, text) = check(tmp.path(), &["."]);
        assert!(!text.contains("WJ0006"), "[{name}] false positive:\n{text}");
    }
}

/// A dependency with a file that does not parse may declare the item in that file: nothing is reported.
#[test]
fn a_dependency_that_does_not_parse_is_not_judged() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path());
    write(tmp.path(), "lib_a/src/broken.wj", "pub fn later( -> {\n");
    app(tmp.path(), LIB_A, "use lib_a::later\n\npub fn f() -> int {\n    1\n}\n");
    let (_, text) = check(tmp.path(), &["."]);
    assert!(!text.contains("WJ0006"), "{text}");
}

/// A module the dependency declares without a Windjammer file (`pub mod native`) is not read, so not judged.
#[test]
fn a_module_the_dependency_declares_without_a_source_file_is_not_judged() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path());
    let root = fs::read_to_string(tmp.path().join("lib_a/src/mod.wj")).unwrap();
    write(tmp.path(), "lib_a/src/mod.wj", &format!("pub mod native\n{root}"));
    app(tmp.path(), LIB_A, "use lib_a::native::Thing\n\npub fn f() -> int {\n    1\n}\n");
    let (_, text) = check(tmp.path(), &["."]);
    assert!(!text.contains("declares no"), "{text}");
}

/// A module of the program named like the dependency is what the path names: the program's own resolution judges it.
#[test]
fn a_program_module_named_like_the_dependency_wins() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path());
    app(tmp.path(), LIB_A, "pub mod lib_a\nuse lib_a::local_only\n\npub fn f() -> int {\n    local_only()\n}\n");
    write(tmp.path(), "app/src/lib_a.wj", "pub fn local_only() -> int {\n    7\n}\n");
    let (_, text) = check(tmp.path(), &["."]);
    assert!(!text.contains("declares no"), "{text}");
}

/// Soundness: what `wj check` now refuses, the compiled build refuses (the generated crate does not compile).
#[test]
fn the_compiled_build_refuses_the_same_import() {
    if Command::new("cargo").arg("--version").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path());
    app(tmp.path(), LIB_A, "use lib_a::present\nuse lib_a::MISSING_SYMBOL\n\npub fn f() -> int {\n    present()\n}\n");
    let o = Command::new(WJ).args(["build", "src", "--library", "--module-file", "--check", "-o", "out"]).current_dir(tmp.path().join("app")).env("NO_COLOR", "1").output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(!o.status.success() && text.contains("WJ0006"), "the build accepted the import:\n{text}");
}
