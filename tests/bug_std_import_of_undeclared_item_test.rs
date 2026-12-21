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

//! `wj check` reports an import of an item a std module does not declare (WJ0006): `use std::fs::File`, which the
//! compiled build lowers to `use windjammer_runtime::fs::File` and rustc rejects (E0432). Before, `wj check` and the
//! interpreter accepted it and only rustc refused it.
//!
//! Precision: every item the surface tables list for a judged module (`STD_ITEMS` plus its functions) imports
//! without WJ0006, alone and in a `{..}` group; globs, `self`, and modules the item table does not cover are not judged.

use std::fs;
use std::path::Path;
use std::process::Command;
use windjammer::stdlib_surface::std_functions::{module, STD_ITEMS};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn check(dir: &Path, source: &str) -> (bool, String) {
    let file = dir.join("main.wj");
    fs::write(&file, source).unwrap();
    let o = Command::new(WJ).arg("check").arg(&file).env("NO_COLOR", "1").output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn import_of_a_type_a_std_module_does_not_declare_is_wj0006() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, out) = check(dir.path(), "use std::fs::File\n\nfn main() {\n    println(\"ok\")\n}\n");
    assert!(!ok, "`use std::fs::File` must not pass `wj check`:\n{out}");
    assert!(out.contains("WJ0006") && out.contains("`std::fs` declares no `File`"), "{out}");
    assert!(out.contains("main.wj:1:14"), "the error points at the missing name:\n{out}");
}

#[test]
fn the_interpreter_refuses_it_too() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.wj");
    fs::write(&file, "use std::fs::File\n\nfn main() {\n    println(\"ran\")\n}\n").unwrap();
    let o = Command::new(WJ).arg("run").arg(&file).env("NO_COLOR", "1").output().unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(!o.status.success() && !out.contains("ran"), "the interpreter runs only what the compiler accepts:\n{out}");
}

#[test]
fn a_missing_name_in_a_group_is_reported_and_a_near_name_is_suggested() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, out) = check(dir.path(), "use std::fs::{read_to_string, Metdata}\n\nfn main() {\n    println(\"ok\")\n}\n");
    assert!(!ok, "{out}");
    assert!(out.contains("`std::fs` declares no `Metdata`"), "{out}");
    assert!(out.contains("std::fs::Metadata"), "the help names the near item:\n{out}");
    assert!(!out.contains("no `read_to_string`"), "{out}");
}

#[test]
fn every_declared_item_imports_without_wj0006() {
    let dir = tempfile::tempdir().unwrap();
    let mut src = String::new();
    for (m, items) in STD_ITEMS {
        let fns = module(m).unwrap_or_default();
        for name in items.iter().chain(fns) {
            src.push_str(&format!("use std::{m}::{name}\n"));
        }
    }
    src.push_str("use std::fs::{Metadata, read_to_string}\nuse std::fs::*\nuse std::not_a_std_module::Anything\n\nfn main() {\n    println(\"ok\")\n}\n");
    let (_, out) = check(dir.path(), &src);
    assert!(!out.contains("WJ0006"), "a declared item was refused:\n{out}");
}
