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

//! A path dependency whose only source file is `mod.wj`. Run parity: `tests/interpreter_projects/dep_mod_wj_only`.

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

/// A package whose only source is `mod.wj` is a library crate with a root (`lib.rs`) named after the package,
/// and it publishes its signatures like any other package.
#[test]
fn package_with_only_mod_wj_generates_a_crate_root() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    package(t, "solo", true, &[]);
    write(t, "solo/src/mod.wj", "pub fn answer() -> int {\n    42\n}\n");
    wj_ok(&["build", "src", "--no-cargo", "-o", "gen"], &t.join("solo"));
    let gen = t.join("solo/gen");
    assert!(gen.join("lib.rs").is_file(), "no crate root: {:?}", fs::read_dir(&gen).unwrap().flatten().map(|e| e.file_name()).collect::<Vec<_>>());
    let manifest = fs::read_to_string(gen.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("path = \"lib.rs\"") && !manifest.contains("_mod_items"), "{manifest}");
    assert!(fs::read_to_string(gen.join("metadata.json")).unwrap().contains("\"answer\""));
    let out = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "--crate-type", "lib", "--crate-name", "solo", "lib.rs", "-o", "libsolo.rlib"]).current_dir(&gen).output().unwrap();
    assert!(out.status.success(), "rustc rejected the crate:\n{}", String::from_utf8_lossy(&out.stderr));
}
