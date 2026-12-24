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

//! What `wj test --interpret` uses as the working directory, pinned.
//!
//! A test file of a project with its own `wj.toml` (`scripts/wj.toml`) run from the directory above it (`wj test --interpret
//! scripts`) runs with `scripts/` as its working directory, not the directory `wj` was started in (26959b22e, audit
//! 2026-12-09). The capability grant is anchored at the same `scripts/` (`../build/**` is the sibling `build/`), so the grant and
//! the relative paths of the test agree. A test that means the sibling directory spells it `../build/..`; spelling it
//! `build/..` names `scripts/build/..` and is denied by the grant, as it is when `wj test` is started inside `scripts/`.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(dir: &Path, name: &str, content: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn wj_test(cwd: &Path, target: &str) -> (bool, String) {
    let o = Command::new(WJ)
        .args(["test", "--interpret", target])
        .current_dir(cwd)
        .env_remove("WJ_CAPS")
        .output()
        .unwrap();
    (
        o.status.success(),
        // Windows prints `./build\d`; compare with `/` separators on every OS.
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
        .replace('\\', "/"),
    )
}

/// `<root>/wj.toml`, `<root>/scripts/wj.toml` (grants `./*.txt` and the sibling `../build/**`), `<root>/build/d`, and one test
/// at `scripts/<test_path>`.
fn game_shape_at(test_path: &str, test_body: &str) -> TempDir {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "wj.toml",
        "[package]\nname = \"outer\"\nversion = \"0.1.0\"\n",
    );
    write(
        d.path(),
        "scripts/wj.toml",
        "[package]\nname = \"s\"\nversion = \"0.1.0\"\n\n[capabilities]\nfs.write = [\"./*.txt\", \"../build/**\"]\nfs.read = [\"./**\", \"../build/**\"]\n",
    );
    write(d.path(), "build/d/f", "x");
    write(
        d.path(),
        &format!("scripts/{test_path}"),
        &format!("use std::fs\n\n@test\nfn test_cwd() {{\n{test_body}\n}}\n"),
    );
    d
}

fn game_shape(test_body: &str) -> TempDir {
    game_shape_at("a_test.wj", test_body)
}

/// Relative paths of the test mean its own project's directory: `here.txt` lands in `scripts/`, and the sibling directory
/// is reached, and allowed by the grant, as `../build/..`.
#[test]
fn a_test_of_a_nested_project_runs_in_its_project_directory() {
    let d = game_shape(
        "    fs::write(\"here.txt\", \"x\").unwrap()\n    assert(fs::remove_dir_all(\"../build/d\").is_ok())",
    );
    let (ok, out) = wj_test(d.path(), "scripts");
    assert!(ok, "{out}");
    assert!(
        d.path().join("scripts/here.txt").exists(),
        "written in scripts/\n{out}"
    );
    assert!(
        !d.path().join("here.txt").exists(),
        "not in the directory wj started in\n{out}"
    );
    assert!(
        !d.path().join("build/d").exists(),
        "the sibling build/d was removed\n{out}"
    );
}

/// The path of the root-relative spelling is the project's `build/`, which the grant does not cover: denied, and nothing in
/// the sibling `build/` is touched.
#[test]
fn a_root_relative_spelling_names_the_project_directory_and_is_denied() {
    let d = game_shape("    fs::remove_dir_all(\"build/d\").unwrap()");
    let (ok, out) = wj_test(d.path(), "scripts");
    assert!(
        !ok && out.contains("capability denied: fs.write(./build/d)"),
        "{out}"
    );
    assert!(
        d.path().join("build/d/f").exists(),
        "the sibling build/d is untouched\n{out}"
    );
}

/// The working directory is the directory of the project's `wj.toml`, not the directory of the test file: a test at
/// `scripts/tests/a_test.wj` writes `here.txt` into `scripts/`, never into `scripts/tests/`. (The tests above put the file in
/// the manifest's own directory, where both readings agree.)
#[test]
fn a_test_file_below_the_manifest_directory_still_runs_in_the_manifest_directory() {
    let d = game_shape_at(
        "tests/a_test.wj",
        "    fs::write(\"here.txt\", \"x\").unwrap()\n    assert(fs::remove_dir_all(\"../build/d\").is_ok())",
    );
    let (ok, out) = wj_test(d.path(), "scripts");
    assert!(ok, "{out}");
    assert!(
        d.path().join("scripts/here.txt").exists(),
        "written in scripts/\n{out}"
    );
    assert!(
        !d.path().join("scripts/tests/here.txt").exists(),
        "not in the test file's directory\n{out}"
    );
    assert!(
        !d.path().join("here.txt").exists(),
        "not in the directory wj started in\n{out}"
    );
}

/// Started inside `scripts/` the write test behaves the same: the location `wj` was started in does not matter.
#[test]
fn the_same_test_started_inside_the_project_behaves_the_same() {
    let d = game_shape("    fs::write(\"here.txt\", \"x\").unwrap()");
    let (ok, out) = wj_test(&d.path().join("scripts"), ".");
    assert!(ok, "{out}");
    assert!(d.path().join("scripts/here.txt").exists(), "{out}");
}
