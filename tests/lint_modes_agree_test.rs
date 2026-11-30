//! The Rust-leakage lints are one set: `wj lint`, `wj build` and `wj run --interpret` all use
//! `linter::lint_text`. Gate: the interpreter path reports the same codes the shared function returns,
//! and every verified-corpus program is clean under it.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::PathBuf;
use std::process::Command;
use windjammer::linter::lint_text;

/// Error-level lint (W0002): `wj build` rejects it; `wj run` (interpreted or compiled) warns and runs the program.
const BAD: &str = "fn f(v: Vec<int>) -> int {\n    let o = v.first()\n    let x = o.unwrap()\n    return x\n}\nfn main() {\n    println(\"${f([1])}\")\n}\n";
/// Warning-level lints only (W0005, W0009): the interpreter reports them and still runs.
/// The pilot's case (W0002 on `parse().unwrap()`), for interpreted and compiled runs.
const PARSE: &str = "fn main() {\n    let n: int = \"21\".parse().unwrap()\n    println(\"${n / 21}\")\n}\n";
const WARN: &str = "fn f(v: Vec<int>) -> int {\n    let w = v.clone()\n    let x = w[0]\n    return x\n}\nfn main() {\n    println(\"${f([1])}\")\n}\n";

#[test]
fn shared_lint_set_reports_leakage_and_style() {
    let codes: Vec<String> = lint_text("t.wj", BAD).unwrap().into_iter().map(|d| d.lint_name).collect();
    assert!(codes.contains(&"W0002".to_string()), "{codes:?}");
    assert!(codes.contains(&"W0009".to_string()), "{codes:?}");
}

fn run_interpreter(src: &str) -> std::process::Output {
    let dir = Scratch::new(&format!("lintmodes-{}", src.len()));
    let f = dir.join("t.wj");
    std::fs::write(&f, src).unwrap();
    Command::new(env!("CARGO_BIN_EXE_wj")).args(["run", "--interpret"]).arg(&f).output().unwrap()
}

#[test]
fn interpreter_reports_the_same_codes() {
    let out = run_interpreter(WARN);
    let err = String::from_utf8_lossy(&out.stderr);
    let codes: Vec<String> = lint_text("t.wj", WARN).unwrap().into_iter().map(|d| d.lint_name).collect();
    assert!(codes.contains(&"W0005".to_string()) && codes.contains(&"W0009".to_string()), "{codes:?}");
    for code in codes {
        assert!(err.contains(&code), "interpreter stderr lacks {code}:\n{err}");
    }
    assert!(String::from_utf8_lossy(&out.stdout).contains('1'), "program still runs");
}

#[test]
fn run_warns_on_error_level_lints_and_runs_the_program() {
    // predictions warn, never refuse: the lint `wj build` refuses is a warning with the `wj fix` hint in a run
    for mode in ["--interpret", "--compiled"] {
        let dir = Scratch::new(&format!("lintmodes-run{mode}"));
        let f = dir.join("t.wj");
        std::fs::write(&f, PARSE).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_wj")).args(["run", mode]).arg(&f).current_dir(dir.path()).env_remove("WJ_AGENT").env_remove("WJ_ERROR_FORMAT").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{mode}: {err}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n", "{mode}: {err}");
        assert!(err.contains("warning") && err.contains("W0002") && err.contains("wj fix"), "{mode}: {err}");
        assert!(!err.contains("not running") && !err.contains("error[") && !err.contains("error:"), "{mode}: no error-level text: {err}");
    }
    // `wj build` still refuses it
    let dir = Scratch::new("lintmodes-build");
    let f = dir.join("t.wj");
    std::fs::write(&f, PARSE).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_wj")).args(["build", "--no-cargo"]).arg(&f).arg("-o").arg(dir.join("out")).output().unwrap();
    assert!(!out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn verified_corpus_is_clean_under_the_shared_lints() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/verified");
    let mut bad = Vec::new();
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "wj") {
            let src = std::fs::read_to_string(&p).unwrap();
            let ds = lint_text(&p.to_string_lossy(), &src).unwrap_or_default();
            if !ds.is_empty() {
                bad.push(format!("{}: {}", p.file_name().unwrap().to_string_lossy(), ds[0].lint_name));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// Span marker: a method-call lint points at the method name, not the end of the expression.
#[test]
fn unwrap_lint_points_at_the_method_name() {
    let src = "fn main() {\n    let v = [1]\n    let x = v.first()\n        .unwrap()\n    println(\"${x}\")\n}\n";
    let d = lint_text("t.wj", src).unwrap().into_iter().find(|d| d.lint_name == "W0002").expect("W0002");
    assert_eq!((d.location.line, d.location.column), (4, 10), "{d}");
}
