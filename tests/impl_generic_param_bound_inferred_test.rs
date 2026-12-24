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

//! A method of `impl<T> Holder<T>` whose body compares two values of type `T` needs `T: PartialEq`, the bound a free
//! function with its own `<T>` gets. The bound is decided from the method's declaration (its parameters typed with a
//! type parameter of the impl), never from its name, and a bound the impl already declares is not repeated.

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
    fs::read_to_string(out.join("lib.rs")).unwrap_or_default()
}

/// The line of the generated Rust that declares `fn name`, with the lines up to its opening brace.
fn signature(rs: &str, name: &str) -> String {
    let start = rs
        .find(&format!("fn {name}"))
        .unwrap_or_else(|| panic!("no `fn {name}` in:\n{rs}"));
    let rest = &rs[start..];
    rest[..rest.find('{').unwrap_or(rest.len())].to_string()
}

#[test]
fn a_method_comparing_two_values_of_the_impl_parameter_gets_partial_eq() {
    let rs = generated(
        "pub struct Holder<T> {\n    pub item: T,\n}\n\nimpl<T> Holder<T> {\n    pub fn matches(x: T, y: T) -> bool {\n        y == x\n    }\n}\n",
    );
    let sig = signature(&rs, "matches");
    assert!(sig.contains("PartialEq"), "no PartialEq bound on the method:\n{sig}\n{rs}");
}

#[test]
fn a_bound_the_impl_declares_is_not_repeated_on_the_method() {
    let rs = generated(
        "pub struct Holder<T> {\n    pub item: T,\n}\n\nimpl<T: PartialEq> Holder<T> {\n    pub fn matches(x: T, y: T) -> bool {\n        y == x\n    }\n}\n",
    );
    let sig = signature(&rs, "matches");
    assert!(!sig.contains("PartialEq"), "the impl's bound was repeated:\n{sig}\n{rs}");
}

#[test]
fn a_method_with_a_type_parameter_named_like_another_methods_is_decided_by_its_own_declaration() {
    // two impls with a method of the same name: only the one that compares gets the bound
    let rs = generated(
        "pub struct A<T> {\n    pub item: T,\n}\n\npub struct B<T> {\n    pub item: T,\n}\n\nimpl<T> A<T> {\n    pub fn probe(x: T, y: T) -> bool {\n        y == x\n    }\n}\n\nimpl<T> B<T> {\n    pub fn probe(x: T, y: T) -> int {\n        1\n    }\n}\n",
    );
    let (a, b) = rs.split_once("impl<T> B<T>").or_else(|| rs.split_once("impl<T: ")).unwrap_or((&rs, ""));
    assert!(signature(a, "probe").contains("PartialEq"), "A::probe lacks the bound:\n{rs}");
    if !b.is_empty() {
        assert!(!signature(b, "probe").contains("PartialEq"), "B::probe got A's bound:\n{rs}");
    }
}
