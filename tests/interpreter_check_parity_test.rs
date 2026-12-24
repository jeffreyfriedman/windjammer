//! Differential gate: the interpreter must not be more permissive than the compiler front end.
//!
//! Invariant: `wj run --interpret FILE` refuses (exit != 0, program never starts) every program
//! `wj check FILE` rejects, and does not refuse a program `wj check` accepts. One decided exception (ADR-0033 (d)):
//! a program whose only check errors are strictness predictions (WJ0003 "the compiled build would reject this": a
//! correct program whose generated Rust rustc would not accept) runs, with the prediction as a stderr warning. Historical miss: the
//! interpreter ran `let x: int = "s"` and printed `s`.
//!
//! Programs: the labeled mutation operators of `common/check_diff_gen.rs` (each MUST be rejected by
//! `wj check`), unmutated controls, the interpreter corpus and the verified examples (valid programs: `wj check` must accept them, so a
//! false positive in the checker cannot silently block the interpreter).

#[path = "common/check_diff_gen.rs"]
mod check_diff_gen;

#[path = "common/rel_key.rs"]
mod rel_key;
use rel_key::rel_key;
use check_diff_gen::{instantiate, OPERATORS};
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const SEEDS: [u64; 2] = [7, 424242];

struct Outcome {
    check_ok: bool,
    /// Every check error is a prediction: strictness (ADR-0033) or a Rust-leakage lint (W####).
    check_strictness_only: bool,
    run_ok: bool,
    run_stdout: String,
    run_stderr: String,
}

fn exercise(src: &str) -> Outcome {
    let tmp = tempfile::TempDir::new().unwrap();
    let f = tmp.path().join("prog.wj");
    std::fs::write(&f, src).unwrap();
    let check = Command::new(WJ)
        .arg("check")
        .arg(&f)
        .current_dir(tmp.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let run = Command::new(WJ)
        .args(["run", "--interpret"])
        .arg(&f)
        .current_dir(tmp.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let check_out = String::from_utf8_lossy(&check.stdout).to_string();
    let errors: Vec<&str> = check_out.lines().filter(|l| l.starts_with("error[")).collect();
    // predictions: strictness (ADR-0033 (d)) and Rust-leakage lints (`error[W0002]`): a run warns and runs the program
    let lint = |l: &str| l.len() > 11 && l.starts_with("error[W") && l[7..11].bytes().all(|b| b.is_ascii_digit()) && l.as_bytes()[11] == b']';
    let strictness = !errors.is_empty() && errors.iter().all(|l| l.contains("the compiled build would reject this") || lint(l));
    Outcome {
        check_ok: check.status.success(),
        check_strictness_only: strictness,
        run_ok: run.status.success(),
        run_stdout: String::from_utf8_lossy(&run.stdout).to_string(),
        run_stderr: String::from_utf8_lossy(&run.stderr).to_string(),
    }
}

/// Problems with one program's pair of outcomes (pure, so the self-tests can feed it broken inputs).
fn judge(name: &str, o: &Outcome) -> Option<String> {
    let refused =
        o.run_stderr.contains("not running") && o.run_stderr.contains("`wj check` reports");
    if !o.check_ok && o.check_strictness_only {
        let warned = o.run_stderr.contains("warning[WJ0003]: this runs interpreted, but the compiled build would reject it")
            || (o.run_stderr.contains("warning[W0") && o.run_stderr.contains("wj fix"));
        if refused || !warned {
            return Some(format!("{name}: a strictness prediction must warn and run, not refuse (refused={refused}, warned={warned})"));
        }
        return None;
    }
    if !o.check_ok && (o.run_ok || !o.run_stdout.is_empty() || !refused) {
        return Some(format!("{name}: `wj check` rejects it but the interpreter did not refuse it (ok={}, stdout={:?})", o.run_ok, o.run_stdout));
    }
    if o.check_ok && refused {
        return Some(format!(
            "{name}: `wj check` accepts it but the interpreter refused it"
        ));
    }
    None
}

fn corpus() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in ["tests/interpreter_corpus", "examples/verified"] {
        files.extend(std::fs::read_dir(root.join(dir)).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wj")));
    }
    files.sort();
    files
        .into_iter()
        .map(|p| {
            let rel = rel_key(p.strip_prefix(root).unwrap());
            (rel, std::fs::read_to_string(&p).unwrap().replace("__SEED__", "1"))
        })
        .collect()
}

#[test]
fn interpreter_refuses_exactly_what_check_rejects() {
    let mut progs: Vec<(String, String)> = Vec::new();
    for seed in SEEDS {
        progs.push((format!("control@{seed}"), instantiate(seed, None)));
        for op in OPERATORS {
            progs.push((format!("{}@{seed}", op.name), instantiate(seed, Some(op))));
        }
    }
    progs.extend(corpus());
    let problems = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for chunk in progs.chunks(progs.len().div_ceil(4)) {
            let problems = &problems;
            s.spawn(move || {
                for (name, src) in chunk {
                    if let Some(p) = judge(name, &exercise(src)) {
                        problems.lock().unwrap().push(p);
                    }
                }
            });
        }
    });
    let problems = problems.into_inner().unwrap();
    assert!(
        problems.is_empty(),
        "{} interpreter/check disagreement(s):\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn the_historical_miss_is_refused() {
    let o = exercise("fn main() {\n    let x: int = \"s\"\n    println(\"${x}\")\n}\n");
    assert!(
        !o.check_ok && !o.run_ok && o.run_stdout.is_empty(),
        "stdout={:?} stderr={:?}",
        o.run_stdout,
        o.run_stderr
    );
}

/// Integer methods rustc defines on only signed or only unsigned receivers (WJ0015 in a compiled build): `wj check` and so the
/// interpreter reject the others, and accept the receivers that have them.
#[test]
fn integer_methods_missing_on_a_receiver_are_refused_like_rustc() {
    let prog = |decl: &str, call: &str| {
        format!("fn main() {{\n    let x: {decl}\n    println(\"${{{call}}}\")\n}}\n")
    };
    let bad = [
        ("u32 = 5", "x.checked_abs():?"),
        ("u32 = 5", "x.checked_isqrt():?"),
        ("i32 = 5", "x.checked_next_power_of_two():?"),
        ("i32 = 5", "x.checked_next_multiple_of(3):?"),
    ];
    for (decl, call) in bad {
        let o = exercise(&prog(decl, call));
        assert!(
            !o.check_ok && !o.run_ok && o.run_stdout.is_empty(),
            "{call} on {decl}: check_ok={} run_ok={} stdout={:?}",
            o.check_ok,
            o.run_ok,
            o.run_stdout
        );
        assert!(
            o.run_stderr.contains("WJ0015"),
            "{call} on {decl}: not WJ0015: {}",
            o.run_stderr
        );
        assert_eq!(judge(call, &o), None);
    }
    let good = [
        ("i32 = -5", "x.checked_abs():?", "Some(5)"),
        ("i32 = 99", "x.checked_isqrt():?", "Some(9)"),
        ("u32 = 5", "x.checked_next_power_of_two():?", "Some(8)"),
        ("u32 = 5", "x.checked_next_multiple_of(3):?", "Some(6)"),
    ];
    for (decl, call, want) in good {
        let o = exercise(&prog(decl, call));
        assert!(
            o.check_ok && o.run_ok && o.run_stdout.trim() == want,
            "{call} on {decl}: check_ok={} run_ok={} stdout={:?} stderr={}",
            o.check_ok,
            o.run_ok,
            o.run_stdout,
            o.run_stderr
        );
    }
}

/// Receivers `wj check` does not type (a suffixed literal binding, a struct field, a list element, an arithmetic result):
/// the interpreter refuses the same methods from the same table, as a compiled build does (rustc E0599, WJ0015), and never
/// prints a `Some(..)` the compiled program could not have produced. The receivers that have the method still run.
#[test]
fn integer_methods_missing_on_an_untyped_receiver_are_refused_at_run_time() {
    let main = |body: &str| {
        format!("struct S {{\n    u: u32,\n    i: i64,\n}}\n\nfn main() {{\n{body}\n}}\n")
    };
    let bad = [
        (
            "    let x = 5u32\n    println(\"${x.checked_abs():?}\")",
            "checked_abs",
        ),
        (
            "    let s = S { u: 5, i: 5 }\n    println(\"${s.u.checked_abs():?}\")",
            "checked_abs",
        ),
        (
            "    let x: u32 = 5\n    println(\"${(x + 1).checked_isqrt():?}\")",
            "checked_isqrt",
        ),
        (
            "    let v: Vec<u32> = [5]\n    println(\"${v[0].checked_abs():?}\")",
            "checked_abs",
        ),
        (
            "    let s = S { u: 5, i: 5 }\n    println(\"${s.i.checked_next_power_of_two():?}\")",
            "checked_next_power_of_two",
        ),
        (
            "    let s = S { u: 5, i: 5 }\n    println(\"${s.i.checked_next_multiple_of(3):?}\")",
            "checked_next_multiple_of",
        ),
    ];
    for (body, method) in bad {
        let o = exercise(&main(body));
        assert!(
            !o.run_ok && o.run_stdout.is_empty(),
            "{body}: run_ok={} stdout={:?} stderr={}",
            o.run_ok,
            o.run_stdout,
            o.run_stderr
        );
        assert!(
            o.run_stderr.contains("WJ0015") && o.run_stderr.contains(method),
            "{body}: not WJ0015 for `{method}`: {}",
            o.run_stderr
        );
    }
    let good = [
        (
            "    let x = 5u32\n    println(\"${x.checked_next_power_of_two():?}\")",
            "Some(8)",
        ),
        (
            "    let s = S { u: 5, i: -5 }\n    println(\"${s.i.checked_abs():?}\")",
            "Some(5)",
        ),
        (
            "    let v: Vec<u32> = [5]\n    println(\"${v[0].checked_next_multiple_of(3):?}\")",
            "Some(6)",
        ),
        ("    println(\"${(99).checked_isqrt():?}\")", "Some(9)"),
    ];
    for (body, want) in good {
        let o = exercise(&main(body));
        assert!(
            o.run_ok && o.run_stdout.trim() == want,
            "{body}: run_ok={} stdout={:?} stderr={}",
            o.run_ok,
            o.run_stdout,
            o.run_stderr
        );
    }
}

#[test]
fn selftest_judge_detects_a_permissive_interpreter() {
    let permissive = Outcome {
        check_ok: false,
        check_strictness_only: false,
        run_ok: true,
        run_stdout: "s\n".into(),
        run_stderr: String::new(),
    };
    assert!(judge("m", &permissive).is_some());
    let crashed_not_refused = Outcome {
        check_ok: false,
        check_strictness_only: false,
        run_ok: false,
        run_stdout: String::new(),
        run_stderr: "boom".into(),
    };
    assert!(
        judge("m", &crashed_not_refused).is_some(),
        "failing for another reason is not a refusal"
    );
    let over = Outcome {
        check_ok: true,
        check_strictness_only: false,
        run_ok: false,
        run_stdout: String::new(),
        run_stderr: "Error: not running x: `wj check` reports 1 error(s)".into(),
    };
    assert!(judge("m", &over).is_some());
    let good = Outcome {
        check_ok: false,
        check_strictness_only: false,
        run_ok: false,
        run_stdout: String::new(),
        run_stderr: "Error: not running x: `wj check` reports 1 error(s)".into(),
    };
    assert!(judge("m", &good).is_none());
    // ADR-0033 (d): a strictness prediction warns and runs; refusing it, or running without the warning, is wrong
    let warned = Outcome {
        check_ok: false,
        check_strictness_only: true,
        run_ok: true,
        run_stdout: "6\n".into(),
        run_stderr: "warning[WJ0003]: this runs interpreted, but the compiled build would reject it: ...".into(),
    };
    assert!(judge("m", &warned).is_none());
    let silent = Outcome { run_stderr: String::new(), ..warned };
    assert!(judge("m", &silent).is_some());
    let refused = Outcome { run_ok: false, run_stdout: String::new(), run_stderr: "Error: not running x: `wj check` reports 1 error(s)".into(), ..silent };
    assert!(judge("m", &refused).is_some());
}
