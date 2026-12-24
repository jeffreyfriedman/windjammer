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

//! Building one file (`wj build src/main.wj`) that imports a struct from a sibling module with `use crate::bag::Bag`
//! must find the struct's declared field types: a list literal for a `Vec<int>` field is `vec![..]`, as in a
//! build of the whole folder, not an array.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn build_main(entry_is_file: bool, import: &str) -> String {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("bag.wj"), "pub struct Bag {\n    pub items: Vec<int>,\n}\n").unwrap();
    fs::write(
        src.join("main.wj"),
        format!("use {import}\n\nfn main() {{\n    let b = Bag {{ items: [1] }}\n    println(\"{{}}\", b.items.len())\n}}\n"),
    )
    .unwrap();
    let out = tmp.path().join("out");
    let target = if entry_is_file { src.join("main.wj") } else { src.clone() };
    let build = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            target.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("wj build");
    assert!(
        build.status.success(),
        "build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    fs::read_to_string(out.join("main.rs")).expect("main.rs")
}

fn assert_vec(rs: &str) {
    assert!(rs.contains("Bag { items: vec![1_i64] }"), "list literal was not a Vec:\n{rs}");
}

#[test]
fn a_single_file_build_types_a_list_literal_for_a_struct_imported_with_a_crate_path() {
    assert_vec(&build_main(true, "crate::bag::Bag"));
}

#[test]
fn a_single_file_build_types_a_list_literal_for_a_struct_imported_by_module_name() {
    assert_vec(&build_main(true, "bag::Bag"));
}

#[test]
fn a_folder_build_types_the_list_literal_with_a_crate_path() {
    assert_vec(&build_main(false, "crate::bag::Bag"));
}

#[test]
fn a_folder_build_types_the_list_literal_with_a_module_name_path() {
    assert_vec(&build_main(false, "bag::Bag"));
}

/// Runs `wj build src/main.wj` over the given files of `src/`; the build's result and its text.
fn build_entry_with(files: &[(&str, &str)], main: &str) -> (bool, String) {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    for (name, text) in files {
        let path = src.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fs::write(src.join("main.wj"), main).unwrap();
    let out = tmp.path().join("out");
    let build = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            src.join("main.wj").to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("wj build");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    (build.status.success(), text)
}

#[test]
fn a_crate_path_naming_no_module_is_a_module_not_found_error() {
    let (ok, text) = build_entry_with(
        &[],
        "use crate::missing::Thing\n\nfn main() {\n    println(\"x\")\n}\n",
    );
    assert!(!ok, "build of an unresolvable crate path succeeded:\n{text}");
    assert!(text.contains("unresolved import `crate::missing`"), "no unresolved-import error:\n{text}");
}

/// Runs `wj build src/main.wj` over the given files and returns the generated `main.rs`.
fn main_rs_with(files: &[(&str, &str)], main: &str) -> String {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    for (name, text) in files {
        fs::write(src.join(name), text).unwrap();
    }
    fs::write(src.join("main.wj"), main).unwrap();
    let out = tmp.path().join("out");
    let build = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["build", src.join("main.wj").to_str().unwrap(), "--output", out.to_str().unwrap(), "--no-cargo"])
        .output()
        .expect("wj build");
    assert!(
        build.status.success(),
        "build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    fs::read_to_string(out.join("main.rs")).expect("main.rs")
}

#[test]
fn two_sibling_modules_declaring_a_struct_of_the_same_name_keep_their_own_field_types() {
    let rs = main_rs_with(
        &[
            ("first.wj", "pub struct Item {\n    pub xs: Vec<int>,\n}\n"),
            ("second.wj", "pub struct Item {\n    pub ys: Vec<int>,\n}\n"),
        ],
        "use crate::first::Item\nuse crate::second\n\nfn main() {\n    let a = Item { xs: [1] }\n    println(\"{}\", a.xs.len())\n}\n",
    );
    assert!(rs.contains("Item { xs: vec![1_i64] }"), "list literal was not a Vec:\n{rs}");
}

#[test]
fn a_sibling_declared_with_mod_and_reached_by_a_crate_path_keeps_its_field_types() {
    let rs = main_rs_with(
        &[("bag.wj", "pub struct Bag {\n    pub items: Vec<int>,\n}\n")],
        "mod bag\nuse crate::bag::Bag\n\nfn main() {\n    let b = Bag { items: [1] }\n    println(\"{}\", b.items.len())\n}\n",
    );
    assert!(rs.contains("Bag { items: vec![1_i64] }"), "list literal was not a Vec:\n{rs}");
}

/// The library call `wj check`, the test runner and the ejector make: the single-file flag is off (`from_env`).
#[test]
fn a_build_without_the_single_file_flag_keeps_the_field_types_of_a_mod_sibling() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("bag.wj"), "pub struct Bag {\n    pub items: Vec<int>,\n}\n").unwrap();
    fs::write(
        src.join("main.wj"),
        "mod bag\nuse crate::bag::Bag\n\nfn main() {\n    let b = Bag { items: [1] }\n    println(\"{}\", b.items.len())\n}\n",
    )
    .unwrap();
    let out = tmp.path().join("out");
    let config = windjammer::compiler_config::CompilerConfig::from_env();
    assert!(!config.entry_use_paths_name_sibling_modules, "the flag must be off for this test");
    windjammer::build_project_with_config(&src.join("main.wj"), &out, windjammer::CompilationTarget::Rust, false, false, &[], &config)
        .expect("build");
    let rs = fs::read_to_string(out.join("main.rs")).expect("main.rs");
    assert!(rs.contains("Bag { items: vec![1_i64] }"), "list literal was not a Vec:\n{rs}");
}
