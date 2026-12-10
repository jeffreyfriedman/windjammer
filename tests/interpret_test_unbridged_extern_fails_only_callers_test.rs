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

//! `wj test --interpret` runs each test as its own program. An `extern fn` that no host bridge, crate host or C library
//! serves fails the tests that call it, with the `[ffi.extern_fn]` refusal naming the extern, and no other test: a
//! module that declares one extern must not take down every test of the package. `wj run` still refuses the program
//! before `main` (covered by `interpreter_features_test.rs`).

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn project() -> TempDir {
    let dir = TempDir::new().unwrap();
    let files: [(&str, &str); 3] = [
        ("wj.toml", "[package]\nname = \"extern_probe\"\nversion = \"0.1.0\"\n\n[lib]\n"),
        (
            "src/host.wj",
            "extern fn wj_probe_unserved_double(x: int) -> int\n\npub fn uses_host(x: int) -> int {\n    wj_probe_unserved_double(x)\n}\n\npub fn pure_add(a: int, b: int) -> int {\n    a + b\n}\n",
        ),
        (
            "src/host_test.wj",
            "use crate::host::pure_add\nuse crate::host::uses_host\n\n@test\nfn test_pure_only() {\n    assert_eq(pure_add(1, 2), 3)\n}\n\n@test\nfn test_calls_unserved_extern() {\n    assert_eq(uses_host(2), 4)\n}\n",
        ),
    ];
    for (rel, text) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    dir
}

fn run(dir: &TempDir) -> (bool, String) {
    let o = Command::new(WJ).args(["test", "--interpret"]).current_dir(dir.path()).env_remove("WJ_AGENT").output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn unbridged_extern_fails_only_the_test_that_calls_it() {
    let dir = project();
    let (ok, text) = run(&dir);
    assert!(!ok, "a test calling an unserved extern must fail:\n{text}");
    assert!(text.contains("test_pure_only ... ok"), "a test that never calls the extern must run and pass:\n{text}");
    assert!(text.contains("test_calls_unserved_extern ... FAILED"), "the calling test must fail:\n{text}");
    assert!(text.contains("1 passed; 1 failed"), "exactly one pass and one failure expected:\n{text}");
}

#[test]
fn unbridged_extern_failure_names_the_extern_and_its_call_site() {
    let dir = project();
    let (_, text) = run(&dir);
    let failure = text.split("---- test_calls_unserved_extern ----").nth(1).unwrap_or_default();
    assert!(
        failure.contains("extern fn wj_probe_unserved_double") && failure.contains("[ffi.extern_fn]"),
        "the failure must carry the ffi.extern_fn refusal naming the extern:\n{text}"
    );
    assert!(failure.contains("host.wj:4"), "the failure must point at the call inside `uses_host` (host.wj line 4):\n{text}");
    assert!(!text.contains("---- test_pure_only ----"), "the pure test must not report a failure:\n{text}");
}
