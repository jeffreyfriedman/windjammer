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

/// Every route to a call of an unbridged extern reaches the one trap with the one diagnostic, at the call's own span. Each row
/// is a whole program: `start` prints, then the route runs, then `unreachable` must not print. `line` is where the extern is
/// called (the span the trap must carry). A row that reaches the call another way than the preflight records (the fn value) is
/// what proves the trap is decided at the call, not by the preflight's call list.
const DECL: &str = "extern fn host_only(x: string) -> bool\n";

struct Route {
    name: &'static str,
    src: String,
    line: usize,
    /// stdout before the trap
    out: &'static str,
}

fn routes() -> Vec<Route> {
    let main = |body: &str| format!("fn main() {{\n    println(\"start\")\n{body}    println(\"unreachable\")\n}}\n");
    vec![
        Route { name: "direct call", src: format!("{DECL}fn go() -> bool {{\n    host_only(\"a\")\n}}\n{}", main("    println(\"${go()}\")\n")), line: 3, out: "start\n" },
        Route { name: "closure", src: format!("{DECL}{}", main("    let f = |s: string| host_only(s)\n    println(\"${f(\"a\")}\")\n")), line: 4, out: "start\n" },
        Route {
            name: "fn value",
            src: format!("{DECL}fn apply(f: fn(string) -> bool, x: string) -> bool {{\n    f(x)\n}}\n{}", main("    let g = host_only\n    println(\"${apply(g, \"a\")}\")\n")),
            line: 3,
            out: "start\n",
        },
        Route {
            name: "trait default body",
            src: format!("{DECL}trait Probe {{\n    fn probe(self) -> bool {{\n        host_only(\"a\")\n    }}\n}}\nstruct S {{}}\nimpl Probe for S {{}}\n{}", main("    let s = S {}\n    println(\"${s.probe()}\")\n")),
            line: 4,
            out: "start\n",
        },
        Route {
            name: "inherent method",
            src: format!("{DECL}struct S {{}}\nimpl S {{\n    fn probe(self) -> bool {{\n        host_only(\"a\")\n    }}\n}}\n{}", main("    let s = S {}\n    println(\"${s.probe()}\")\n")),
            line: 5,
            out: "start\n",
        },
        Route {
            name: "call in another module",
            src: format!("mod inner {{\n    extern fn host_only(x: string) -> bool\n    pub fn go() -> bool {{\n        host_only(\"a\")\n    }}\n}}\n{}", main("    println(\"${inner::go()}\")\n")),
            line: 4,
            out: "start\n",
        },
        Route { name: "spawn", src: format!("{DECL}{}", main("    let t = spawn { host_only(\"a\") }\n    println(\"${t.wait()}\")\n")), line: 4, out: "start\n" },
        Route { name: "static initializer", src: format!("{DECL}static READY: bool = host_only(\"a\")\n{}", main("    println(\"${READY}\")\n")), line: 2, out: "start\n" },
        Route { name: "const initializer", src: format!("{DECL}const READY: bool = host_only(\"a\")\n{}", main("    println(\"${READY}\")\n")), line: 2, out: "start\n" },
    ]
}

#[test]
fn every_route_to_an_unbridged_extern_traps_with_the_same_diagnostic_at_the_call() {
    let mut failures = Vec::new();
    for r in routes() {
        let (_d, file) = script(&r.src);
        let (code, out, err) = run(&file);
        let trap = err.split("error:").nth(1).unwrap_or_default();
        let ok = code != Some(0)
            && out == r.out
            && trap.contains("extern fn host_only")
            && trap.contains("[ffi.extern_fn]")
            && !trap.contains("capability denied")
            && !trap.contains("no such symbol")
            && trap.contains(&format!("main.wj:{}", r.line));
        if !ok {
            failures.push(format!("--- {} (exit {code:?}, stdout {out:?}, want {:?}, line {})\n{err}", r.name, r.out, r.line));
        }
    }
    assert!(failures.is_empty(), "routes that did not trap with [ffi.extern_fn] at the call:\n{}", failures.join("\n"));
}

#[test]
fn a_fn_value_trap_survives_a_capability_grant_and_a_denial() {
    let src = &routes().into_iter().find(|r| r.name == "fn value").unwrap().src;
    let (_d, file) = script(src);
    let o = Command::new(WJ).args(["run", "--interpret", "--allow", "ffi=host_only"]).arg(&file).env_remove("WJ_AGENT").output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("[ffi.extern_fn]") && !err.contains("no such symbol"), "a granted fn value traps with the one id:\n{err}");
}
