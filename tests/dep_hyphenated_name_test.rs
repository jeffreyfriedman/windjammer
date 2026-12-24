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

/// A dependency in a folder with a hyphen (`ui-kit`) whose committed manifests name it with an underscore (`ui_kit`).
fn kit_with_its_own_manifest(root: &Path) {
    write(root, "ui-kit/wj.toml", "[package]\nname = \"ui_kit\"\nversion = \"0.1.0\"\n\n[lib]\n");
    write(root, "ui-kit/Cargo.toml", "[package]\nname = \"ui_kit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nloud = []\n\n[lib]\npath = \"gen/lib.rs\"\n");
    write(root, "ui-kit/src/mod.wj", "pub mod text\n");
    write(root, "ui-kit/src/text.wj", "pub fn shout(s: string) -> string {\n    \"${s}!\"\n}\n");
}

const KIT_USER: &str = "use ui_kit::text::shout\n\nfn main() {\n    println(shout(\"hi\"))\n}\n";

fn kit_lines(manifest: &str) -> Vec<&str> {
    manifest.lines().filter(|l| l.starts_with("ui-kit") || l.starts_with("ui_kit")).collect()
}

#[test]
fn a_dependency_folder_with_a_hyphen_and_a_package_name_with_an_underscore_links() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    kit_with_its_own_manifest(tmp.path());
    for key in ["ui_kit", "ui-kit"] {
        write(&app, "wj.toml", &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{key} = {{ path = \"../ui-kit\" }}\n"));
        write(&app, "src/main.wj", KIT_USER);
        write(&app, "tests/shout_test.wj", "use ui_kit::text::shout\n\n@test\nfn shouts() {\n    assert_eq(shout(\"a\"), \"a!\")\n}\n");
        for mode in ["--interpret", "--compiled"] {
            let o = wj(&["run", mode], &app);
            let err = String::from_utf8_lossy(&o.stderr);
            assert_eq!(String::from_utf8_lossy(&o.stdout), "hi!\n", "`{key}` {mode}: {err}");
        }
        wj_ok(&["test"], &app);
    }
}

/// The declaration in wj.toml is the dependency: a crate of that name found by its folder does not stand beside it or replace it.
#[test]
fn a_declared_dependency_is_written_once_and_as_declared() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    kit_with_its_own_manifest(tmp.path());
    write(&app, "src/main.wj", KIT_USER);
    for (key, package) in [("ui_kit", ""), ("ui-kit", "package = \"ui_kit\"")] {
        write(&app, "wj.toml", &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{key} = {{ path = \"../ui-kit\", features = [\"loud\"] }}\n"));
        wj_ok(&["build", "src/main.wj", "--no-cargo", "-o", "out"], &app);
        let manifest = fs::read_to_string(app.join("out/Cargo.toml")).unwrap();
        let lines = kit_lines(&manifest);
        assert_eq!(lines.len(), 1, "{manifest}");
        assert!(lines[0].starts_with(&format!("{key} = ")) && lines[0].contains("features = [\"loud\"]") && lines[0].contains(package), "{manifest}");
    }
}

/// With no declaration the crate is found by its folder, and the line names the package as that folder's manifest spells it.
#[test]
fn an_undeclared_crate_found_by_its_folder_is_named_exactly() {
    let tmp = tempfile::tempdir().unwrap();
    kit_with_its_own_manifest(tmp.path());
    write(tmp.path(), "main.wj", KIT_USER);
    wj_ok(&["build", "main.wj", "--no-cargo", "-o", "out"], tmp.path());
    let manifest = fs::read_to_string(tmp.path().join("out/Cargo.toml")).unwrap();
    let lines = kit_lines(&manifest);
    assert_eq!(lines.len(), 1, "{manifest}");
    assert!(lines[0].contains("package = \"ui_kit\""), "{manifest}");
}
