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

//! `pub use dep::item`: the re-exporting crate's `metadata.json` carries the dependency's entry, so a dependent that
//! names only the re-exporting crate reads the callee's formals. Run parity: `tests/interpreter_projects/dep_reexported_function`.

use std::collections::HashMap;
use std::path::PathBuf;
use windjammer::metadata::{carry_reexports, CrateMetadata, FunctionSignature};
use std::fs;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn package(root: &Path, name: &str, lib: bool, deps: &[&str]) {
    let lib = if lib { "\n[lib]\n" } else { "" };
    let deps: String = deps.iter().map(|d| format!("{d} = {{ path = \"../{d}\" }}\n")).collect();
    write(root, &format!("{name}/wj.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n{lib}\n[dependencies]\n{deps}"));
}

fn wj(args: &[&str], cwd: &Path) -> std::process::Output {
    Command::new(WJ).args(args).current_dir(cwd).output().unwrap()
}

fn wj_ok(args: &[&str], cwd: &Path) {
    let out = wj(args, cwd);
    assert!(out.status.success(), "wj {args:?} failed:\n{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

fn program(src: &str) -> windjammer::parser::Program<'static> {
    let tokens = windjammer::lexer::Lexer::new(src).tokenize_with_locations();
    let parser = Box::leak(Box::new(windjammer::parser::Parser::new_with_source(tokens, "t.wj".to_string(), src.to_string())));
    parser.parse().expect("parses")
}

fn function(params: &[&str], ownership: &[&str], parent: Option<&str>) -> FunctionSignature {
    let json = serde_json::json!({
        "params": params, "return_type": "Int", "is_associated": parent.is_some(), "parent_type": parent,
        "param_ownership": ownership,
    });
    serde_json::from_value(json).expect("a function entry")
}

fn dependency(dir: &std::path::Path) -> HashMap<String, PathBuf> {
    let mut base = CrateMetadata::new();
    base.functions.insert("total".into(), function(&["Reference(Vec(Int))"], &["Borrowed"], None));
    base.functions.insert("other".into(), function(&["Int"], &["Owned"], None));
    base.functions.insert("Registry::register".into(), function(&["Custom(\"Registry\")", "Int"], &["MutBorrowed", "Owned"], Some("Registry")));
    base.functions.insert("Registry2::register".into(), function(&["Int"], &["Owned"], Some("Registry2")));
    base.structs.insert("Registry".into(), HashMap::from([("n".to_string(), "Int".to_string())]));
    base.variant_payloads.insert("Kind::B".into(), vec!["Int".into()]);
    base.consts.insert("LIMIT".into(), "Int".into());
    base.copy_structs.push("Registry".into());
    base.serde_types = Some(vec!["Registry".into()]);
    std::fs::write(dir.join("metadata.json"), serde_json::to_string(&base).unwrap()).unwrap();
    HashMap::from([("base".to_string(), dir.to_path_buf())])
}

#[test]
fn a_reexported_item_carries_its_dependency_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let external = dependency(tmp.path());
    let programs = [program("pub use base::total\npub use base::api::Registry\npub use base::{Kind, LIMIT}\nuse base::other\npub use own::other\n")];
    let mut meta = CrateMetadata::new();
    carry_reexports(&mut meta, &programs, &external);
    let mut functions: Vec<&str> = meta.functions.keys().map(String::as_str).collect();
    functions.sort();
    // `other` is imported, not re-exported; `Registry2` is another type whose name starts with `Registry`.
    assert_eq!(functions, ["Registry::register", "total"]);
    assert_eq!(meta.functions["total"].param_ownership, ["Borrowed"]);
    assert_eq!(meta.structs.keys().collect::<Vec<_>>(), ["Registry"]);
    assert_eq!(meta.variant_payloads.keys().collect::<Vec<_>>(), ["Kind::B"]);
    assert_eq!(meta.consts.keys().collect::<Vec<_>>(), ["LIMIT"]);
    assert_eq!(meta.copy_structs, ["Registry"]);
    assert_eq!(meta.serde_types, Some(vec!["Registry".to_string()]));
}

#[test]
fn a_local_entry_wins_a_rename_is_keyed_by_its_new_name_and_a_glob_carries_everything() {
    let tmp = tempfile::tempdir().unwrap();
    let external = dependency(tmp.path());
    let mut meta = CrateMetadata::new();
    meta.functions.insert("total".into(), function(&["Int"], &["Owned"], None));
    carry_reexports(&mut meta, &[program("pub use base::total\npub use base::other as another\n")], &external);
    assert_eq!(meta.functions["total"].param_ownership, ["Owned"], "the crate's own `total` is kept");
    assert!(meta.functions.contains_key("another") && !meta.functions.contains_key("other"));

    let mut all = CrateMetadata::new();
    carry_reexports(&mut all, &[program("pub use base::*\n")], &external);
    assert_eq!(all.functions.len(), 4);
    let mut module_glob = CrateMetadata::new();
    carry_reexports(&mut module_glob, &[program("pub use base::api::*\n")], &external);
    assert!(module_glob.functions.is_empty());
}

/// `pub use base::total` in `umbrella`: `umbrella`'s metadata holds `total` exactly as `base` wrote it, so a
/// dependent that names only `umbrella` borrows and types the argument as the callee declares.
#[test]
fn reexported_dependency_function_is_in_the_reexporting_crates_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    package(t, "base", true, &[]);
    write(t, "base/src/mod.wj", "pub mod api\npub use api::total\n");
    write(t, "base/src/api.wj", "pub fn total(xs: Vec<int>) -> int {\n    let mut s = 0\n    for x in xs {\n        s = s + x\n    }\n    s\n}\n");
    package(t, "umbrella", true, &["base"]);
    write(t, "umbrella/src/mod.wj", "pub mod own\npub use own::own_total\npub use base::total\n");
    write(t, "umbrella/src/own.wj", "use base::total\n\npub fn own_total(xs: Vec<int>) -> int {\n    total(xs)\n}\n");
    package(t, "app", false, &["umbrella"]);
    write(t, "app/src/main.wj", "use umbrella::total\nuse umbrella::own_total\n\nfn main() {\n    println(\"${own_total([1, 2, 3])}\")\n    println(\"${total([1, 2, 3])}\")\n}\n");

    wj_ok(&["build", "src", "--no-cargo", "-o", "gen"], &t.join("base"));
    wj_ok(&["build", "src", "--no-cargo", "-o", "gen"], &t.join("umbrella"));
    let entry = |dir: &str| {
        let meta: serde_json::Value = serde_json::from_str(&fs::read_to_string(t.join(dir).join("gen/metadata.json")).unwrap()).unwrap();
        meta["functions"]["total"].clone()
    };
    assert!(!entry("base").is_null());
    assert_eq!(entry("umbrella"), entry("base"), "the re-export carries the dependency's entry unchanged");

    wj_ok(&["build", "src/main.wj", "--no-cargo", "-o", "out"], &t.join("app"));
    let main = fs::read_to_string(t.join("app/out/main.rs")).unwrap();
    assert!(main.contains("total(&vec![1_i64, 2_i64, 3_i64])") && main.contains("own_total(&vec![1_i64, 2_i64, 3_i64])"), "both calls pass `&Vec<i64>`:\n{main}");
}
