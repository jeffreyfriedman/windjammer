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

//! A test that would pass fails when it read a file that was not there and never asked about it
//! (`docs/design/interp-missing-named-read.md`). Must-fail: take the `missing_read_failure` call out of
//! `runner.rs::run_one_test` and `a_missing_named_file_fails_the_test_and_names_path_and_directory` goes red.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// A package `pkg/` under a repo root that has `data/present.txt`, with `pkg/src/probe_test.wj` holding `body`; the test
/// runs from `pkg/`, so `../data/...` is the repo-relative spelling that used to work from the root.
fn run(body: &str) -> (bool, String) {
    // not under the system temp directory: a read there is "the test's own business" and never flagged
    let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(base).unwrap();
    let dir = TempDir::new_in(base).unwrap();
    let files = [
        ("pkg/wj.toml", "[package]\nname = \"probe\"\nversion = \"0.1.0\"\n\n[lib]\n\n[capabilities]\nfs.read = [\"../**\"]\n".to_string()),
        ("data/present.txt", "hello".to_string()),
        ("pkg/src/probe_test.wj", format!("use std::fs\n\n{body}")),
    ];
    for (rel, text) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let o = Command::new(WJ).args(["test", "--interpret"]).current_dir(dir.path().join("pkg")).env_remove("WJ_AGENT").output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn a_missing_named_file_fails_the_test_and_names_path_and_directory() {
    let (ok, text) = run("@test\nfn skips_what_it_cannot_read() {\n    let text = fs::read_to_string(\"../data/absent.txt\").unwrap_or(\"\")\n    if text == \"\" { return }\n    assert(false)\n}\n");
    assert!(!ok, "the test must fail:\n{text}");
    assert!(text.contains("skips_what_it_cannot_read ... FAILED"), "{text}");
    assert!(text.contains("../data/absent.txt") && text.contains("does not exist"), "the path as written:\n{text}");
    assert!(text.contains("working directory") && text.contains("pkg"), "the directory it resolved against (on Windows with a \\\\?\\ prefix):\n{text}");
}

#[test]
fn a_probed_file_is_optional() {
    let (ok, text) = run("@test\nfn checks_first() {\n    if !fs::exists(\"../data/absent.txt\") { return }\n    assert(false)\n}\n\n@test\nfn reads_what_it_probed() {\n    assert(!fs::exists(\"../data/absent.txt\"))\n    assert(fs::read_to_string(\"../data/absent.txt\").is_err())\n}\n");
    assert!(ok, "a probed file may be missing:\n{text}");
}

#[test]
fn a_present_file_passes() {
    let (ok, text) = run("@test\nfn reads_it() {\n    assert_eq(fs::read_to_string(\"../data/present.txt\").unwrap(), \"hello\")\n}\n");
    assert!(ok, "{text}");
}

#[test]
fn a_missing_file_in_the_temp_directory_is_the_tests_own_business() {
    let (ok, text) = run("use std::env\n\n@test\nfn reads_its_own_scratch() {\n    let p = env::temp_dir() + \"/never-made-by-anyone.txt\"\n    assert(fs::read_to_string(p).is_err())\n}\n");
    assert!(ok, "{text}");
}
