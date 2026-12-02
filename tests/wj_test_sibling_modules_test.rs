#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
))]

//! Compiled `wj test` on a flat multi-file project: the tests import sibling modules
//! (`use lib_a::double`, braced `use lib_a::{..}`, `use lib_b` reaching `lib_a` in turn).
//! The harness crate must declare every module the tests reach, or each import is E0432.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn copy_fixture(dest: &Path) {
    let src =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wj_test_sibling_modules");
    for entry in fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, dest.join(path.file_name().unwrap())).unwrap();
    }
}

#[test]
fn compiled_wj_test_declares_sibling_modules_the_tests_reach() {
    let tmp = TempDir::new().unwrap();
    copy_fixture(tmp.path());

    let output = Command::new(env!("CARGO_BIN_EXE_wj"))
        .current_dir(tmp.path())
        .env("WJ_TEST_KEEP_TEMP", "1")
        .env("WJ_ALLOW_TOOLCHAIN_MISMATCH", "1")
        .args(["test", "."])
        .output()
        .expect("run wj test");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(
        !combined.contains("E0432"),
        "sibling module imports must resolve:\n{combined}"
    );
    assert!(output.status.success(), "wj test must pass:\n{combined}");
    assert!(
        combined.contains("2 passed"),
        "both tests must run and pass:\n{combined}"
    );

    let temp_dir = combined
        .lines()
        .find_map(|l| l.strip_prefix("WJ_TEST_KEEP_TEMP:"))
        .expect("WJ_TEST_KEEP_TEMP path in output")
        .trim()
        .to_string();
    let lib = fs::read_to_string(Path::new(&temp_dir).join("lib.rs")).expect("harness lib.rs");
    // The form the compiled tests use to reach a sibling (the one rustc reported as E0432).
    let test_rs =
        fs::read_to_string(Path::new(&temp_dir).join("lib_a_test.rs")).expect("lib_a_test.rs");
    let _ = fs::remove_dir_all(&temp_dir);
    assert!(
        test_rs.contains("use super::lib_a::"),
        "expected the `use super::lib_a::..` form:\n{test_rs}"
    );
    for module in ["lib_a", "lib_b", "support", "lib_a_test", "lib_b_test"] {
        assert!(
            lib.contains(&format!("pub mod {module};")),
            "harness lib.rs must declare {module}:\n{lib}"
        );
    }
}
