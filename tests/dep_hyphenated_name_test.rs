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

//! A path dependency whose package name has a hyphen.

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

/// A package named with a hyphen (`foo-core`) is a generated crate named `foo_core`: the dependent's manifest
/// must name that package, or cargo finds "no matching package named `foo-core`".
#[test]
fn hyphenated_dependency_name_links_the_generated_crate() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    package(t, "foo-core", true, &[]);
    write(t, "foo-core/src/mod.wj", "pub fn answer() -> i32 {\n    42\n}\n");
    package(t, "app", true, &["foo-core"]);
    write(t, "app/src/mod.wj", "use foo_core::answer\n\npub fn doubled() -> i32 {\n    answer() * 2\n}\n");
    wj_ok(&["build", "src", "--library", "--module-file", "--no-cargo", "-o", "out"], &t.join("app"));

    let manifest = fs::read_to_string(t.join("app/out/Cargo.toml")).unwrap();
    let line = manifest.lines().find(|l| l.starts_with("foo-core")).unwrap_or_else(|| panic!("no foo-core dependency:\n{manifest}"));
    let dep_dir = line.split("path = \"").nth(1).and_then(|r| r.split('"').next()).unwrap();
    let dep_manifest = fs::read_to_string(Path::new(dep_dir).join("Cargo.toml")).unwrap();
    assert!(dep_manifest.contains("name = \"foo_core\""), "{dep_manifest}");
    assert!(line.contains("package = \"foo_core\""), "the dependency must name the package its crate declares: {line}");
    let check = Command::new("cargo").args(["check", "--quiet"]).current_dir(t.join("app/out")).output().unwrap();
    assert!(check.status.success(), "cargo check of the dependent failed:\n{}\n{manifest}", String::from_utf8_lossy(&check.stderr));
}
