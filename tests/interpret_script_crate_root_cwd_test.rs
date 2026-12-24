#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! `crate::` inside a package module names the package root, not the directory `wj run` was started in or the folder
//! the script sits in (`module_system::project::script_module_roots`). A script in `scripts/` that uses a module of
//! `src/`, which in turn calls `crate::other::f`, must give the same answer from the package root and from `scripts/`.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn package() -> TempDir {
    let dir = TempDir::new().unwrap();
    let files = [
        ("wj.toml", "[package]\nname = \"probe\"\nversion = \"0.1.0\"\n"),
        ("src/main.wj", "use gp::*\nfn main() { println(\"${check()}\") }\n"),
        ("src/gp.wj", "pub fn check() -> int { 7 }\n"),
        ("src/bp.wj", "pub fn run() -> int {\n    crate::gp::check()\n}\n"),
        ("scripts/t.wj", "use bp::*\n\nfn main() {\n    println(\"${run()}\")\n}\n"),
    ];
    for (rel, text) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    dir
}

fn run_from(cwd: &Path, script: &str) -> (bool, String) {
    let o = Command::new(WJ)
        .args(["run", "--interpret", "--no-lint", script])
        .current_dir(cwd)
        .env_remove("WJ_AGENT")
        .output()
        .unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn a_script_reaches_crate_paths_from_the_package_root() {
    let pkg = package();
    let (ok, text) = run_from(pkg.path(), "scripts/t.wj");
    assert!(ok && text.contains('7'), "{text}");
}

#[test]
fn a_script_reaches_crate_paths_from_its_own_directory() {
    let pkg = package();
    let (ok, text) = run_from(&pkg.path().join("scripts"), "t.wj");
    assert!(ok && text.contains('7') && !text.contains("cannot resolve"), "{text}");
}

#[test]
fn a_script_reaches_crate_paths_from_an_unrelated_directory() {
    let pkg = package();
    let elsewhere = TempDir::new().unwrap();
    let script = pkg.path().join("scripts/t.wj");
    let (ok, text) = run_from(elsewhere.path(), script.to_str().unwrap());
    assert!(ok && text.contains('7') && !text.contains("cannot resolve"), "{text}");
}
