//! f32 bit-exactness: every program of `tests/f32_parity` prints f32 results as `to_bits()` hex and f64 widenings
//! as `{:016x}`; the tree walker, the resolved engine, the resolved engine with every loop eager in machine code
//! (`WJ_JIT_LOOP_HOT=0`) and the COMPILED Rust program (`wj build --no-cargo` + rustc) must print the same bytes
//! (ADR-0030: an agent comparing `wj run` and `wj run --compiled` sees the same bits). Programs use only
//! operations whose f32 result Rust defines exactly (no libm function: those are ledger rows L1/L2).
//! Soundness: `docs/design/interp-f32-units.md`.
//!
//! The `f32_jit_*` programs are pure f32 scalar code (locals, parameters, literals, arithmetic, comparisons, casts and
//! the exact methods): machine code must take every loop and function body of them
//! (`docs/design/interp-soundness/f32-scalars.md`), so the eager run above really is the machine code's answer.
//! `f32_jit_containers.wj` adds f32 stores into and loads from vectors, struct fields and maps
//! (`docs/design/interp-soundness/f32-rows.md`).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn programs() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/f32_parity");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wj")).collect();
    v.sort();
    v
}

fn interpreted(p: &Path, engine: &str, loop_hot: Option<&str>) -> String {
    let mut c = Command::new(WJ);
    c.env_remove("WJ_JIT_LOOP_HOT");
    if let Some(h) = loop_hot {
        c.env("WJ_JIT_LOOP_HOT", h);
    }
    let o = c.args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{} ({engine}): {}{}", p.display(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into()
}

fn compiled(p: &Path) -> String {
    let scratch = Scratch::new("f32bits");
    let out = scratch.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let b = Command::new(WJ).args(["build", "--no-cargo", "--no-lint", "-o"]).arg(&out).arg(p).output().unwrap();
    assert!(b.status.success(), "wj build {}: {}", p.display(), String::from_utf8_lossy(&b.stderr));
    let rs = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.path()).find(|f| f.extension().is_some_and(|e| e == "rs")).expect("no .rs emitted");
    let bin = scratch.join("prog");
    let r = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(&rs).output().unwrap();
    assert!(r.status.success(), "rustc rejected {}: {}", p.display(), String::from_utf8_lossy(&r.stderr));
    let run = Command::new(&bin).output().unwrap();
    String::from_utf8_lossy(&run.stdout).into()
}

#[test]
fn f32_programs_print_the_same_bits_in_every_engine_and_compiled_rust() {
    let progs = programs();
    assert!(!progs.is_empty());
    for p in progs {
        let walker = interpreted(&p, "walker", None);
        let resolved = interpreted(&p, "resolved", None);
        let eager = interpreted(&p, "resolved", Some("0"));
        let rust = compiled(&p);
        assert!(!walker.is_empty(), "{} printed nothing", p.display());
        assert_eq!(walker, rust, "{}: walker differs from compiled Rust", p.display());
        assert_eq!(resolved, rust, "{}: resolved engine differs from compiled Rust", p.display());
        assert_eq!(eager, rust, "{}: eager machine-code loops differ from compiled Rust", p.display());
    }
}

/// stderr of the eager machine-code run with `WJ_JIT_DEBUG`: the `[jit]` verdicts and the counter lines.
fn eager_report(p: &Path, mutant: Option<&str>) -> (String, String) {
    let mut c = Command::new(WJ);
    c.env_remove("WJ_JIT").env_remove("WJ_JIT_MUTANT").env("WJ_JIT_DEBUG", "1").env("WJ_JIT_LOOP_HOT", "0");
    if let Some(m) = mutant {
        c.env("WJ_JIT_MUTANT", m);
    }
    let o = c.args(["run", "--interpret", "--no-lint", "--engine", "resolved"]).arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    (String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

fn counter(report: &str, line: &str, name: &str) -> u64 {
    let l = report.lines().find_map(|l| l.strip_prefix(line)).unwrap_or_else(|| panic!("no `{line}` line in:\n{report}"));
    let words: Vec<&str> = l.split_whitespace().collect();
    words.chunks(2).find(|w| w[0] == name).and_then(|w| w.get(1)?.parse().ok()).unwrap_or_else(|| panic!("no `{name}` in `{l}`"))
}

/// The f32 scalar programs run in machine code: no loop or function body of them is refused, and f32 units are
/// compiled. Before f32 was a unit scalar every loop of these programs was `outside the subset`.
#[test]
fn f32_scalar_programs_are_not_refused_by_machine_code() {
    let progs: Vec<PathBuf> = programs().into_iter().filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("f32_jit_")).collect();
    assert!(progs.len() >= 4, "the f32_jit_* programs are missing");
    for p in progs {
        let (_, report) = eager_report(&p, None);
        let refused: Vec<&str> = report.lines().filter(|l| l.contains("outside the subset")).collect();
        assert!(refused.is_empty(), "{}: machine code refused\n{}", p.display(), refused.join("\n"));
        assert_eq!(counter(&report, "[fallback] ", "jitrefused"), 0, "{}: {report}", p.display());
        assert!(counter(&report, "[fast] ", "f32units") > 0, "{}: no f32 unit was compiled\n{report}", p.display());
    }
}

/// Mutation gate (debug builds): each rounding rule of the f32 lowering left out changes the bits some program prints
/// (`docs/design/interp-soundness/f32-scalars.md`).
#[test]
#[cfg(debug_assertions)]
fn every_f32_rounding_rule_is_load_bearing() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (mutant, program) in F32_MUTANTS {
        let p = root.join(program);
        let walker = interpreted(&p, "walker", None);
        let (clean, _) = eager_report(&p, None);
        assert_eq!(clean, walker, "{program}: eager machine code differs from the walker");
        let (out, _) = eager_report(&p, Some(mutant));
        assert_ne!(out, walker, "mutant `{mutant}` survived {program}");
    }
}

/// Each f32 mutant of `src/interpreter/resolved/jit/lower_expr.rs` with a program whose output it changes.
#[cfg(debug_assertions)]
const F32_MUTANTS: &[(&str, &str)] = &[
    ("f32noround", "tests/f32_parity/f32_jit_casts.wj"),
    ("f32endround", "tests/f32_parity/f32_jit_scalar_loops.wj"),
    ("f32litcmp", "tests/engine_parity/jit_f32_open_literals.wj"),
    ("f32nearest", "tests/f32_parity/f32_jit_fn_units.wj"),
    ("f32operand", "tests/engine_parity/jit_f32_open_literals.wj"),
    ("f32nofold", "tests/f32_parity/f32_jit_scalar_loops.wj"),
    ("f32cast", "tests/f32_parity/f32_jit_casts.wj"),
];
