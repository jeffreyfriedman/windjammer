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

//! An `extern fn` that nothing serves (no host bridge, crate host or C library) does not refuse an interpreted run. The
//! program starts, `wj run --interpret` warns once up front, and the call traps with the `[ffi.extern_fn]` diagnostic and
//! its source span only if execution reaches it. `wj test --interpret` fails just the tests that reach it.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const NEVER_CALLED: &str = "extern fn host_only(x: string) -> bool\nfn pick(real: bool, x: string) -> bool {\n    if real { return host_only(x) }\n    x.len() > 0\n}\nfn main() {\n    println(\"start\")\n    println(\"${pick(false, \"a\")}\")\n}\n";

const CALLED: &str = "extern fn host_only(x: string) -> bool\nfn pick(real: bool, x: string) -> bool {\n    if real { return host_only(x) }\n    x.len() > 0\n}\nfn main() {\n    println(\"start\")\n    println(\"${pick(true, \"a\")}\")\n    println(\"unreachable\")\n}\n";

fn script(src: &str) -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("main.wj");
    fs::write(&file, src).unwrap();
    (dir, file)
}

fn run(file: &std::path::Path) -> (Option<i32>, String, String) {
    let o = Command::new(WJ).args(["run", "--interpret"]).arg(file).env_remove("WJ_AGENT").output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
}

#[test]
fn unreached_unbridged_extern_does_not_refuse_the_run() {
    let (_d, file) = script(NEVER_CALLED);
    let (code, out, err) = run(&file);
    assert_eq!(code, Some(0), "the run must proceed:\n{out}\n{err}");
    assert_eq!(out, "start\ntrue\n", "stdout:\n{out}\nstderr:\n{err}");
    assert!(err.contains("warning[ffi.extern_fn]") && err.contains("host_only"), "a static warning must name the extern:\n{err}");
    assert!(err.contains("main.wj:1") || err.contains("main.wj:3"), "the warning carries a source span:\n{err}");
}

#[test]
fn reached_unbridged_extern_traps_with_diagnostic_and_span() {
    let (_d, file) = script(CALLED);
    let (code, out, err) = run(&file);
    assert_eq!(out, "start\n", "output before the call stays, nothing after it:\n{out}\n{err}");
    assert_ne!(code, Some(0), "the trap must fail the run:\n{err}");
    let trap = err.split("error:").nth(1).unwrap_or_default();
    assert!(trap.contains("extern fn host_only") && trap.contains("[ffi.extern_fn]"), "trap must carry the ffi.extern_fn diagnostic:\n{err}");
    assert!(trap.contains("main.wj:3"), "trap must point at the call in `pick` (line 3):\n{err}");
}

#[test]
fn only_the_test_that_reaches_the_extern_fails() {
    let dir = TempDir::new().unwrap();
    let files: [(&str, &str); 3] = [
        ("wj.toml", "[package]\nname = \"lazy_probe\"\nversion = \"0.1.0\"\n\n[lib]\n"),
        ("src/host.wj", "extern fn host_only(x: string) -> bool\n\npub fn pick(real: bool, x: string) -> bool {\n    if real { return host_only(x) }\n    x.len() > 0\n}\n"),
        (
            "src/host_test.wj",
            "use crate::host::pick\n\n@test\nfn test_skips_extern() {\n    assert(pick(false, \"a\"))\n}\n\n@test\nfn test_reaches_extern() {\n    assert(pick(true, \"a\"))\n}\n",
        ),
    ];
    for (rel, text) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let o = Command::new(WJ).args(["test", "--interpret"]).current_dir(dir.path()).env_remove("WJ_AGENT").output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(!o.status.success(), "one test fails, so the run fails:\n{text}");
    assert!(text.contains("test_skips_extern ... ok"), "{text}");
    assert!(text.contains("test_reaches_extern ... FAILED"), "{text}");
    assert!(text.contains("1 passed; 1 failed"), "{text}");
}
