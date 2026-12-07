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

//! GPU offload rung A0 (`src/interpreter/resolved/jit/offload.rs`; design `interp-gpu-offload.md` §2, gates O1 and O2):
//! every loop of `tests/gpu_offload/eligible/*.wj` and `tests/gpu_offload/refused/*.wj` marked `// expect: VERDICT`
//! gets exactly that verdict on its `[gpu]` line under `WJ_JIT_DEBUG`, at f32 and f64, each refusal under its own rule.
//! The decision is by declaration: a user `fn sqrt` is user code and an effectful helper with a harmless name is
//! refused for its effect. Mutants (debug builds) show the checks are load-bearing: without E7 a prefix sum is
//! admitted, without the device's f64 feature an f64 kernel is admitted on a device without f64, and deciding a call by
//! its spelling turns the user `sqrt` into the intrinsic.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

#[derive(Debug)]
struct Run {
    out: String,
    err: String,
    code: Option<i32>,
}

fn dir(kind: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gpu_offload").join(kind)
}

fn corpus(kind: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir(kind)).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "wj")).collect();
    v.sort();
    assert!(!v.is_empty(), "no programs in tests/gpu_offload/{kind}");
    v
}

/// `(line of the loop head, expected verdict)` for each `// expect: VERDICT` line (the loop is on the next line).
fn expects(p: &Path) -> Vec<(usize, String)> {
    let src = std::fs::read_to_string(p).unwrap();
    let v: Vec<(usize, String)> = src.lines().enumerate().filter_map(|(i, l)| l.trim().strip_prefix("// expect:").map(|x| (i + 2, x.trim().to_string()))).collect();
    assert!(!v.is_empty(), "{} has no `// expect:` line", p.display());
    v
}

/// A device with native f64 for the `eligible/*_f64.wj` programs; every other program runs on one without it.
fn device(p: &Path) -> Option<&'static str> {
    let f64 = p.parent().is_some_and(|d| d.ends_with("eligible")) && p.file_stem().is_some_and(|s| s.to_string_lossy().ends_with("_f64"));
    f64.then_some("f64")
}

fn run(p: &Path, arm: Arm) -> Run {
    let mut c = Command::new(WJ);
    for v in ["WJ_JIT", "WJ_JIT_LOOP_HOT", "WJ_JIT_DEBUG", "WJ_JIT_INLINE_STEP", "WJ_JIT_SHADOW_CHECK", "WJ_GPU_DEVICE", "WJ_FOR_MUT_LOWER"] {
        c.env_remove(v);
    }
    arm.apply(&mut c);
    c.env("WJ_JIT_DEBUG", "1").env("WJ_JIT_LOOP_HOT", "0").env("WJ_JIT_INLINE_STEP", "1");
    if let Some(d) = device(p) {
        c.env("WJ_GPU_DEVICE", d);
    }
    let o = c.args(["run", "--interpret", "--no-lint", "--deterministic-time", "--engine", "resolved"]).arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    Run { out: String::from_utf8_lossy(&o.stdout).into(), err: String::from_utf8_lossy(&o.stderr).into(), code: o.status.code() }
}

/// The verdicts printed for the loop at `line` of `p` (one per classification the loop was entered with).
fn verdicts(r: &Run, p: &Path, line: usize) -> Vec<String> {
    let key = format!("{}:{line} -> ", p.file_name().unwrap().to_string_lossy());
    r.err.lines().filter(|l| l.starts_with("[gpu] loop ")).filter_map(|l| l.split_once(&key).map(|(_, v)| v.to_string())).collect()
}

/// Every marked loop of `kind` gets its verdict (and only that verdict), and the program runs to its end.
fn check(kind: &str) {
    let mut bad = Vec::new();
    for p in corpus(kind) {
        let r = run(&p, Arm::NONE);
        if r.code != Some(0) {
            bad.push(format!("{}: exit {:?}\n{}", p.display(), r.code, r.err));
            continue;
        }
        for (line, want) in expects(&p) {
            let got = verdicts(&r, &p, line);
            if got.is_empty() || got.iter().any(|v| !v.starts_with(&want)) {
                bad.push(format!("{}:{line}: want `{want}`, got {got:?}\nstderr:\n{}", p.display(), r.err));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

#[test]
fn eligible_loops_offload_at_f32_and_f64() {
    check("eligible");
}

#[test]
fn refused_loops_name_their_rule() {
    check("refused");
}

/// The corpus covers both widths on each side and every rule a loop can fail statically (E10 and E11 are entry guards).
#[test]
fn the_corpus_covers_both_widths_and_every_static_rule() {
    let all = |kind: &str| corpus(kind).iter().flat_map(|p| expects(p).into_iter().map(|(_, v)| v)).collect::<Vec<_>>();
    let (yes, no) = (all("eligible"), all("refused"));
    for w in ["offload(f32)", "offload(f64)"] {
        assert!(yes.iter().any(|v| v == w), "no eligible program expects {w}");
    }
    for r in ["E1", "E2", "E3", "E4", "E5", "E6", "E7", "E8", "E9"] {
        assert!(no.iter().any(|v| *v == format!("refuse({r})")), "no refused program expects rule {r}");
    }
}

/// Gate O2: the user's `fn sqrt` is inlined as its own body (a multiply), not taken for the float intrinsic.
#[test]
fn a_user_sqrt_is_user_code() {
    let p = dir("eligible").join("user_sqrt_f32.wj");
    let r = run(&p, Arm::NONE);
    let (line, _) = expects(&p)[0];
    let v = verdicts(&r, &p, line);
    assert!(v.iter().all(|v| v.contains("ops=") && v.contains("mul") && !v.contains("sqrt")), "{v:?}\n{}", r.err);
}

/// The verdict of the first marked loop of `p` (`None`: no `[gpu]` line for it).
#[cfg(debug_assertions)]
fn first_verdict(p: &Path, r: &Run) -> Option<String> {
    let (line, _) = expects(p)[0];
    verdicts(r, p, line).into_iter().next()
}

/// Mutant `mutant` turns the first marked loop of `program`'s verdict from one that starts with `from` into one that
/// starts with `to`.
#[cfg(debug_assertions)]
fn mutant_flips(kind: &str, program: &str, mutant: &str, from: &str, to: &str) {
    let p = dir(kind).join(program);
    let runner = |a: Arm| run(&p, a);
    let reach = |r: &Run| first_verdict(&p, r).is_some_and(|v| v.starts_with(from));
    mutant::killed(program, mutant, &runner, (from, &reach), &|_, m| first_verdict(&p, m).is_some_and(|v| v.starts_with(to))).unwrap_or_else(|e| panic!("{e}"));
}

/// Gate O1: without the E7 check, a prefix sum (a dependence across iterations) is admitted.
#[cfg(debug_assertions)]
#[test]
fn without_e7_a_prefix_sum_is_admitted() {
    mutant_flips("refused", "prefix_sum_f32.wj", "gpunoe7", "refuse(E7)", "offload(f32)");
}

/// Gate O1: ignoring the device's f64 feature admits an f64 kernel on a device without native f64.
#[cfg(debug_assertions)]
#[test]
fn ignoring_the_device_f64_feature_admits_f64() {
    mutant_flips("refused", "f64_no_device.wj", "gpuanyf64", "refuse(E3)", "offload(f64)");
}

/// Gate O2: deciding a call by its spelling takes the user's `sqrt` for the intrinsic.
#[cfg(debug_assertions)]
#[test]
fn deciding_by_spelling_takes_the_user_sqrt_for_the_intrinsic() {
    let p = dir("eligible").join("user_sqrt_f32.wj");
    let runner = |a: Arm| run(&p, a);
    let user = |r: &Run| first_verdict(&p, r).is_some_and(|v| v.starts_with("offload(f32)") && !v.contains("sqrt"));
    mutant::killed("user_sqrt_f32.wj", "gpuspelling", &runner, ("the user sqrt inlines as a multiply", &user), &|_, m| first_verdict(&p, m).is_some_and(|v| v.contains("sqrt")))
        .unwrap_or_else(|e| panic!("{e}"));
}

/// The analysis only reports: a program prints the same with and without `WJ_JIT_DEBUG` (no `[gpu]` line without it).
#[test]
fn the_dump_changes_nothing_else() {
    for p in corpus("eligible").into_iter().chain(corpus("refused")) {
        let with = run(&p, Arm::NONE);
        let mut c = Command::new(WJ);
        for v in ["WJ_JIT", "WJ_JIT_DEBUG", "WJ_GPU_DEVICE", "WJ_FOR_MUT_LOWER", "WJ_JIT_SHADOW_CHECK"] {
            c.env_remove(v);
        }
        Arm::NONE.apply(&mut c);
        let o = c.env("WJ_JIT_LOOP_HOT", "0").env("WJ_JIT_INLINE_STEP", "1").args(["run", "--interpret", "--no-lint", "--deterministic-time", "--engine", "resolved"]).arg(&p).stdin(std::process::Stdio::null()).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), with.out, "{}", p.display());
        assert!(!String::from_utf8_lossy(&o.stderr).contains("[gpu]"), "{}", p.display());
    }
}
