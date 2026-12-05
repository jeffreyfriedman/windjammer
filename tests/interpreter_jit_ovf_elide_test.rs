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

//! A loop counter's increment without its overflow check (`src/interpreter/resolved/jit/ovf_elide.rs`, counter
//! `ovfelide`). `tests/engine_parity/jit_ovf_elide_widths.wj` runs `while j < e { ...; j += 1 }` at every integer width
//! with the counter two below the width's maximum and the bound at it: every loop elides its check and the program
//! prints what the walker prints. Each `tests/engine_parity/jit_ovf_elide_refused_*.wj` program breaks one condition of
//! the proof and its increment really overflows: the check stays (`ovfelide` is 0) and the run matches the walker's
//! panic, location and locals. A mutant of each condition elides the check there and changes the program's output
//! (debug builds). `tests/engine_parity/jit_ovf_elide_len.wj` bounds untyped counters by a `Vec`'s length (a `let` of
//! it and `v.len()` in the condition): those units elide; the refused programs bound them by a struct's own `len`, a
//! `let mut` of a length, arithmetic and a parameter, and an `i32` counter keeps its check against a length.
//! `tests/engine_parity/jit_ovf_elide_next.wj` computes the counter's `j + 1` before its increment at the width's
//! maximum (counter `nextelide`); the `jit_ovf_elide_refused_next_*` programs compute it after the increment and in the
//! condition, where it overflows: the check stays there, and its mutant drops it.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// `WJ_JIT_LOOP_HOT=0`: every loop enters machine code on its first iteration.
const HOT0: Option<&str> = Some("0");

const WIDTHS: &str = "jit_ovf_elide_widths.wj";

/// The loops of the widths program (each elides its check).
const WIDTH_LOOPS: u64 = 12;

/// Programs whose increment keeps its check, each with the mutant that drops the condition it breaks (`None`: the
/// condition is guarded twice, see `the_double_guarded_programs_survive_each_single_mutant`).
const REFUSED: &[(&str, Option<&str>)] = &[
    ("jit_ovf_elide_refused_le.wj", Some("ovfle")),
    ("jit_ovf_elide_refused_step2.wj", Some("ovfstep")),
    ("jit_ovf_elide_refused_if_inc.wj", Some("ovfdefs")),
    ("jit_ovf_elide_refused_nested_inc.wj", Some("ovfdefs")),
    ("jit_ovf_elide_refused_inner_inc.wj", Some("ovftop")),
    ("jit_ovf_elide_refused_place.wj", None),
    ("jit_ovf_elide_refused_closure.wj", Some("ovfboxed")),
    ("jit_ovf_elide_refused_width.wj", Some("ovfwidth")),
    ("jit_ovf_elide_refused_or.wj", Some("ovfor")),
    ("jit_ovf_elide_refused_mutref.wj", None),
    ("jit_ovf_elide_refused_user_len.wj", Some("ovflenvec")),
    ("jit_ovf_elide_refused_len_mut.wj", Some("ovflenmut")),
    ("jit_ovf_elide_refused_len_arith.wj", Some("ovflenany")),
    ("jit_ovf_elide_refused_len_param.wj", Some("ovfwidth")),
];

const LEN: &str = "jit_ovf_elide_len.wj";

/// The units of the length program that elide: the outer loop of `neg` (its `let n = v.len()`, lowered in machine
/// code, bounds the inner loop) and the loop of `direct` (`j < v.len()`). With `n` bound by `let n: usize = 2`
/// instead, `neg` elides nothing: its count comes from the length rule alone.
const LEN_UNITS: u64 = 2;

/// An `i32` counter against a length: it keeps its check, and no program can show the overflow (`ovflen64`).
const LEN_I32: &str = "jit_ovf_elide_refused_len_i32.wj";

/// `j + 1` before the increment, at six widths and in a triangular loop bounded by a length: one unit each.
const NEXT: &str = "jit_ovf_elide_next.wj";
const NEXT_UNITS: u64 = 7;

/// Programs whose `j + 1` keeps its check (the increment's own check is elided), with the mutant that drops it.
const REFUSED_NEXT: &[(&str, &str)] =
    &[("jit_ovf_elide_refused_next_top.wj", "ovfnxttop"), ("jit_ovf_elide_refused_next_cond.wj", "ovfnxtcond")];

fn prog(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine_parity").join(name)
}

#[derive(Debug)]
struct Run {
    out: String,
    err: String,
    code: Option<i32>,
}

/// `step`: `WJ_JIT_INLINE_STEP`; `hot`: `WJ_JIT_LOOP_HOT`; `arm`: the mutant (`tests/common/mutant.rs`); `debug`:
/// `WJ_JIT_DEBUG`.
fn run(p: &Path, engine: &str, step: bool, hot: Option<&str>, arm: Arm, debug: bool) -> Run {
    let mut c = Command::new(WJ);
    for v in ["WJ_JIT", "WJ_JIT_LOOP_HOT", "WJ_JIT_DEBUG", "WJ_JIT_INLINE_STEP"] {
        c.env_remove(v);
    }
    arm.apply(&mut c);
    if step {
        c.env("WJ_JIT_INLINE_STEP", "1");
    }
    if let Some(h) = hot {
        c.env("WJ_JIT_LOOP_HOT", h);
    }
    if debug {
        c.env("WJ_JIT_DEBUG", "1");
    }
    let o = c.args(["run", "--interpret", "--no-lint", "--deterministic-time", "--engine", engine]).arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    Run { out: String::from_utf8_lossy(&o.stdout).into(), err: String::from_utf8_lossy(&o.stderr).into(), code: o.status.code() }
}

/// Counter `name` of a `WJ_JIT_DEBUG` run's `[fast]` line.
fn counter(err: &str, name: &str) -> u64 {
    let line = err.lines().find_map(|l| l.strip_prefix("[fast] ")).expect("no [fast] line");
    let mut words = line.split_whitespace();
    while let Some(w) = words.next() {
        if w == name {
            return words.next().and_then(|n| n.parse().ok()).expect("counter value");
        }
    }
    panic!("no {name} counter in `{line}`")
}

/// `[jit] ... compiled` verdicts of a `WJ_JIT_DEBUG` run (one per unit compiled).
fn compiled_units(err: &str) -> usize {
    err.lines().filter(|l| l.starts_with("[jit]") && l.trim_end().ends_with("compiled")).count()
}

/// The programs print what the walker prints (stdout, stderr with the panic, its location and the frame's locals, exit
/// status) with the step-inline switch on and off, at the default hotness and with every loop eager.
#[test]
fn ovf_elide_programs_match_the_walker() {
    let names = [WIDTHS, LEN, LEN_I32, NEXT].into_iter().chain(REFUSED.iter().map(|(n, _)| *n)).chain(REFUSED_NEXT.iter().map(|(n, _)| *n));
    for name in names {
        let p = prog(name);
        let w = run(&p, "walker", false, None, Arm::NONE, false);
        assert!(!w.out.is_empty(), "{name} printed nothing");
        for step in [false, true] {
            for hot in [None, HOT0] {
                let r = run(&p, "resolved", step, hot, Arm::NONE, false);
                let what = format!("{name} (switch {}, hot {hot:?})", if step { "on" } else { "off" });
                assert_eq!(r.out, w.out, "{what}: stdout differs from the walker");
                assert_eq!(r.err, w.err, "{what}: stderr differs from the walker");
                assert_eq!(r.code, w.code, "{what}: exit status differs from the walker");
            }
        }
    }
}

/// The widths program reaches every width's maximum without a panic, and the refused programs overflow in the walker
/// (so a check that is wrongly dropped there shows).
#[test]
fn the_edges_are_reached() {
    let w = run(&prog(WIDTHS), "walker", false, None, Arm::NONE, false);
    for line in ["i8 127 2", "i16 32767 2", "i32 2147483647 2", "i64 9223372036854775807 2", "isize 9223372036854775807 2"] {
        assert!(w.out.contains(line), "widths: no `{line}`:\n{}", w.out);
    }
    for line in ["u8 255 2", "u16 65535 2", "u32 4294967295 2", "u64 18446744073709551615 2", "usize 18446744073709551615 2"] {
        assert!(w.out.contains(line), "widths: no `{line}`:\n{}", w.out);
    }
    assert_eq!(w.code, Some(0), "widths: {}", w.err);
    let w = run(&prog(LEN), "walker", false, None, Arm::NONE, false);
    assert_eq!((w.out.as_str(), w.code), ("-10\n0\n", Some(0)), "length program: {}", w.err);
    for (name, _) in REFUSED {
        let r = run(&prog(name), "walker", false, None, Arm::NONE, false);
        assert!(r.err.contains("overflow"), "{name}: the walker does not overflow:\n{}", r.err);
        assert_ne!(r.code, Some(0), "{name}");
    }
}

/// Every loop of the widths program elides its check (one count per loop unit), with the switch on and off; the
/// refused programs elide none.
#[test]
fn the_ovfelide_counter_fires_exactly_where_the_check_cannot_fire() {
    for step in [false, true] {
        let r = run(&prog(WIDTHS), "resolved", step, HOT0, Arm::NONE, true);
        assert_eq!(counter(&r.err, "ovfelide"), WIDTH_LOOPS, "widths (switch {step}): not every loop elides:\n{}", r.err);
        let r = run(&prog(LEN), "resolved", step, HOT0, Arm::NONE, true);
        assert_eq!(counter(&r.err, "ovfelide"), LEN_UNITS, "length program (switch {step}): not every length-bound unit elides:\n{}", r.err);
        let r = run(&prog(LEN_I32), "resolved", step, HOT0, Arm::NONE, true);
        assert!(compiled_units(&r.err) > 0, "{LEN_I32}: no loop compiled:\n{}", r.err);
        assert_eq!(counter(&r.err, "ovfelide"), 0, "{LEN_I32} (switch {step}): an i32 counter elided against a length:\n{}", r.err);
        for (name, _) in REFUSED {
            let r = run(&prog(name), "resolved", step, HOT0, Arm::NONE, true);
            assert!(compiled_units(&r.err) > 0, "{name}: no loop compiled:\n{}", r.err);
            assert_eq!(counter(&r.err, "ovfelide"), 0, "{name} (switch {step}): a check that can fire was elided:\n{}", r.err);
        }
    }
}

/// Firing gate (debug builds): `nofast-ovfelide` keeps every check, and the program still prints what the walker
/// prints.
#[cfg(debug_assertions)]
#[test]
fn the_ovfelide_gate_fires() {
    let p = prog(WIDTHS);
    let runner = |a: Arm| run(&p, "resolved", false, HOT0, a, true);
    let elides = |r: &Run| counter(&r.err, "ovfelide") == WIDTH_LOOPS;
    let m = mutant::killed(WIDTHS, "nofast-ovfelide", &runner, ("every loop elides", &elides), &|_, m| counter(&m.err, "ovfelide") == 0)
        .unwrap_or_else(|e| panic!("nofast-ovfelide: still elided: {e}"));
    assert_eq!(m.out, run(&p, "walker", false, None, Arm::NONE, false).out);
}

/// The judged run of a refused program (no `WJ_JIT_DEBUG`: its stdout and stderr are what a mutant must change) and,
/// the stderr of the same run with `WJ_JIT_DEBUG`, which shows a loop compiled.
#[cfg(debug_assertions)]
fn judged(p: &Path, a: Arm) -> (Run, String) {
    (run(p, "resolved", false, HOT0, a, false), run(p, "resolved", false, HOT0, a, true).err)
}

/// Each condition's mutant elides the check of the program that breaks it, and the run changes: the overflow panic is
/// gone (the counter wraps and the loop's guard ends it). Judged on a baseline whose loop compiled and that overflows.
#[cfg(debug_assertions)]
#[test]
fn every_ovf_elide_mutant_changes_its_program() {
    for (name, m) in REFUSED {
        let Some(m) = m else { continue };
        let p = prog(name);
        let reached = |o: &(Run, String)| compiled_units(&o.1) > 0 && o.0.err.contains("overflow");
        mutant::killed(name, m, &|a| judged(&p, a), ("a loop compiles and the increment overflows", &reached), &|c, m| {
            (&m.0.out, &m.0.err) != (&c.0.out, &c.0.err)
        })
        .unwrap_or_else(|e| panic!("{e}"));
    }
}

/// A counter handed to a callee that writes it is refused twice over: the argument hands `j` out (`ovfalias`), and the
/// walker passes the place, which makes `j` a walker slot (`ovfboxed`): `bump(&mut j)` is an island, and a bare `j`
/// bound to an inferred `&mut` parameter is boxed too. Each mutant alone leaves the other guard, so both programs are
/// unchanged under each. No program reaches `ovfalias` alone: every write through a handed-out counter boxes it, so
/// the syntax check is a second guard, kept because the slot kinds are the walker's and may change.
#[cfg(debug_assertions)]
#[test]
fn the_double_guarded_programs_survive_each_single_mutant() {
    for name in ["jit_ovf_elide_refused_mutref.wj", "jit_ovf_elide_refused_place.wj"] {
        let p = prog(name);
        let reached = |o: &(Run, String)| compiled_units(&o.1) > 0 && o.0.err.contains("overflow");
        for m in ["ovfalias", "ovfboxed"] {
            mutant::spared(name, m, &|a| judged(&p, a), ("a loop compiles and the increment overflows", &reached), &|c, m| {
                (&m.0.out, &m.0.err) == (&c.0.out, &c.0.err)
            })
            .unwrap_or_else(|e| panic!("{e}"));
        }
    }
}

/// `ovflen64` (every counter width against a length) cannot be killed: an `i32` counter overflows below a length only
/// when the `Vec` holds more than `i32::MAX` elements. The mutant reaches the `i32` program (its check is elided) and
/// leaves the output unchanged.
#[cfg(debug_assertions)]
#[test]
fn ovflen64_elides_the_i32_counter_without_a_visible_change() {
    let p = prog(LEN_I32);
    let reached = |o: &(Run, String)| compiled_units(&o.1) > 0;
    mutant::spared(LEN_I32, "ovflen64", &|a| judged(&p, a), ("a loop compiles", &reached), &|c, m| {
        counter(&c.1, "ovfelide") == 0 && counter(&m.1, "ovfelide") > 0 && (&m.0.out, &m.0.err) == (&c.0.out, &c.0.err)
    })
    .unwrap_or_else(|e| panic!("{e}"));
}

/// `j + 1` reaches each width's maximum before the increment without a panic, and overflows in the walker after the
/// increment and in the condition.
#[test]
fn the_next_edges_are_reached() {
    let w = run(&prog(NEXT), "walker", false, None, Arm::NONE, false);
    for line in ["i8 127 127", "i32 2147483647 2147483647", "i64 9223372036854775807 9223372036854775807", "u8 255 255"] {
        assert!(w.out.contains(line), "next: no `{line}`:\n{}", w.out);
    }
    for line in ["u64 18446744073709551615 18446744073709551615", "usize 18446744073709551615 18446744073709551615", "tri 35"] {
        assert!(w.out.contains(line), "next: no `{line}`:\n{}", w.out);
    }
    assert_eq!(w.code, Some(0), "next: {}", w.err);
    for (name, _) in REFUSED_NEXT {
        let r = run(&prog(name), "walker", false, None, Arm::NONE, false);
        assert!(r.err.contains("overflow"), "{name}: the walker does not overflow:\n{}", r.err);
        assert_ne!(r.code, Some(0), "{name}");
    }
}

/// Every unit of the next program elides its `j + 1` check, with the switch on and off; the refused programs elide
/// their increment's check (`ovfelide`) but not the `j + 1`.
#[test]
fn the_nextelide_counter_fires_exactly_where_the_check_cannot_fire() {
    for step in [false, true] {
        let r = run(&prog(NEXT), "resolved", step, HOT0, Arm::NONE, true);
        assert_eq!(counter(&r.err, "nextelide"), NEXT_UNITS, "next (switch {step}): not every unit elides:\n{}", r.err);
        for (name, _) in REFUSED_NEXT {
            let r = run(&prog(name), "resolved", step, HOT0, Arm::NONE, true);
            assert!(counter(&r.err, "ovfelide") > 0, "{name}: no loop elided its increment:\n{}", r.err);
            assert_eq!(counter(&r.err, "nextelide"), 0, "{name} (switch {step}): a check that can fire was elided:\n{}", r.err);
        }
    }
}

/// Firing gate (debug builds): `nofast-nextelide` keeps every `j + 1` check, and the program still prints what the
/// walker prints.
#[cfg(debug_assertions)]
#[test]
fn the_nextelide_gate_fires() {
    let p = prog(NEXT);
    let runner = |a: Arm| run(&p, "resolved", false, HOT0, a, true);
    let elides = |r: &Run| counter(&r.err, "nextelide") == NEXT_UNITS;
    let m = mutant::killed(NEXT, "nofast-nextelide", &runner, ("every unit elides", &elides), &|_, m| counter(&m.err, "nextelide") == 0)
        .unwrap_or_else(|e| panic!("nofast-nextelide: still elided: {e}"));
    assert_eq!(m.out, run(&p, "walker", false, None, Arm::NONE, false).out);
}

/// Each `j + 1` mutant elides the check of the program that breaks its condition, and the run changes: the overflow
/// panic is gone.
#[cfg(debug_assertions)]
#[test]
fn every_next_mutant_changes_its_program() {
    for (name, m) in REFUSED_NEXT {
        let p = prog(name);
        let reached = |o: &(Run, String)| compiled_units(&o.1) > 0 && o.0.err.contains("overflow");
        mutant::killed(name, m, &|a| judged(&p, a), ("a loop compiles and `j + 1` overflows", &reached), &|c, m| {
            (&m.0.out, &m.0.err) != (&c.0.out, &c.0.err)
        })
        .unwrap_or_else(|e| panic!("{e}"));
    }
}
