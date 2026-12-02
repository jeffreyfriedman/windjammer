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

//! The forced inline of a step-loop call (`WJ_JIT_INLINE_STEP`, `src/interpreter/resolved/jit/inline_step.rs`;
//! stage 1 of `docs/design/interp-step-loop-unit.md`, branch `perf-interp-l23-design`). Every `tests/engine_parity/step_inline_*.wj` program must
//! print what the walker prints (stdout, stderr with locations and backtraces, exit status) with the switch on and
//! off, at the default hotness and with every loop eager; the `stepinline` counter fires exactly for the programs
//! whose callee machine code inlines; a mutant of each obligation changes a program's output (debug builds).
//! `step_inline_trap_after.wj` is the stage-1 limit: a call that fails after changing state fails loudly.
//!
//! A call statement the switch does not inline, whose callee can be a function unit, is a native call (step 2a of
//! `docs/design/interp-call-unit.md`, `jit/rt.rs::call_unit`): the `tests/engine_parity/jit_callunit_*.wj` programs
//! must match the walker in the same way, the `callunit` counter fires exactly for them, and a mutant of each of its
//! obligations changes a program's output.
//!
//! A pure helper call in expression position (stage S1, `jit/inline_pure.rs`) is inlined as its value: the
//! `tests/engine_parity/jit_inline_pure_*.wj` programs must match the walker in the same way, the `inlinepure` counter
//! fires exactly for the programs whose helper inlines, and its mutants change a program's output.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// Programs the switch must not change (all but the stage-1 limit).
const PARITY: &[&str] = &[
    "step_inline_nbody.wj",
    "step_inline_two_vecs.wj",
    "step_inline_shadow.wj",
    "step_inline_struct_field.wj",
    "step_inline_early_return.wj",
    "step_inline_effect.wj",
    "step_inline_recursion.wj",
    "step_inline_trap_before.wj",
    "jit_callunit_return.wj",
    "jit_callunit_mutscalar.wj",
    "jit_callunit_push.wj",
    "jit_callunit_panic.wj",
    "jit_callunit_order.wj",
    "jit_callunit_recursive.wj",
    "jit_callunit_nested.wj",
    "jit_callunit_shadow.wj",
    "jit_inline_pure_values.wj",
    "jit_inline_pure_trap.wj",
    "jit_inline_pure_shadow.wj",
    "jit_inline_pure_coerce.wj",
    "jit_inline_pure_refused.wj",
];

/// `WJ_JIT_LOOP_HOT=0`: every loop enters machine code on its first iteration.
const HOT0: Option<&str> = Some("0");

fn prog(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine_parity").join(name)
}

#[derive(Debug)]
struct Run {
    out: String,
    err: String,
    code: Option<i32>,
}

/// `step`: the switch; `hot`: `WJ_JIT_LOOP_HOT`; `arm`: the mutant (`tests/common/mutant.rs`); `debug`: `WJ_JIT_DEBUG`.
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
    let o = c
        .args(["run", "--interpret", "--no-lint", "--deterministic-time", "--engine", engine])
        .arg(p)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    Run { out: String::from_utf8_lossy(&o.stdout).into(), err: String::from_utf8_lossy(&o.stderr).into(), code: o.status.code() }
}

/// The `stepinline` count of a `WJ_JIT_DEBUG` run's `[fast]` line.
fn stepinline(err: &str) -> u64 {
    counter(err, "stepinline")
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

#[test]
fn step_inline_programs_match_the_walker_with_the_switch_on_and_off() {
    for name in PARITY {
        let p = prog(name);
        let w = run(&p, "walker", false, None, Arm::NONE, false);
        assert!(!w.out.is_empty(), "{name} printed nothing");
        for step in [false, true] {
            for hot in [None, Some("0")] {
                let r = run(&p, "resolved", step, hot, Arm::NONE, false);
                let what = format!("{name} (switch {}, hot {hot:?})", if step { "on" } else { "off" });
                assert_eq!(r.out, w.out, "{what}: stdout differs from the walker");
                assert_eq!(r.err, w.err, "{what}: stderr differs from the walker");
                assert_eq!(r.code, w.code, "{what}: exit status differs from the walker");
            }
        }
    }
}

#[test]
fn a_call_that_fails_after_changing_state_fails_loudly_with_the_switch_on() {
    let p = prog("step_inline_trap_after.wj");
    let w = run(&p, "walker", false, None, Arm::NONE, false);
    let off = run(&p, "resolved", false, None, Arm::NONE, false);
    assert_eq!((&off.out, &off.err, off.code), (&w.out, &w.err, w.code), "switch off: differs from the walker");
    let on = run(&p, "resolved", true, None, Arm::NONE, false);
    assert!(on.err.contains("WJ_JIT_INLINE_STEP"), "switch on: no loud error: {}", on.err);
    assert_ne!(on.code, Some(0));
}

#[test]
fn the_stepinline_counter_fires_exactly_where_the_callee_inlines() {
    let inlined = ["step_inline_nbody.wj", "step_inline_two_vecs.wj", "step_inline_struct_field.wj", "step_inline_trap_before.wj"];
    let not = ["step_inline_shadow.wj", "step_inline_early_return.wj", "step_inline_effect.wj", "step_inline_recursion.wj"];
    for name in inlined {
        let r = run(&prog(name), "resolved", true, None, Arm::NONE, true);
        assert!(stepinline(&r.err) > 0, "{name}: the step call was not inlined:\n{}", r.err);
        let off = run(&prog(name), "resolved", false, None, Arm::NONE, true);
        assert_eq!(stepinline(&off.err), 0, "{name}: inlined with the switch off");
    }
    for name in not {
        let r = run(&prog(name), "resolved", true, None, Arm::NONE, true);
        assert_eq!(stepinline(&r.err), 0, "{name}: a call that must not inline did:\n{}", r.err);
    }
}

/// The deferral rule: with the switch on, the step loop of the n-body program is compiled on its first entry, so
/// the callee's own loops never become units: exactly one unit, the step loop, inlining the call.
#[test]
fn the_step_loop_is_the_only_unit_of_the_nbody_program() {
    let r = run(&prog("step_inline_nbody.wj"), "resolved", true, None, Arm::NONE, true);
    assert_eq!(compiled_units(&r.err), 1, "{}", r.err);
    assert!(stepinline(&r.err) > 0);
}

/// Firing gates (debug builds): the counter is the fast path's (`nofast-stepinline`), and the deferral rule is what
/// keeps the callee's loops from compiling first (`deferinl`).
#[cfg(debug_assertions)]
#[test]
fn the_step_inline_gates_fire() {
    let p = prog("step_inline_nbody.wj");
    let runner = |a: Arm| run(&p, "resolved", true, None, a, true);
    let inlines = |r: &Run| stepinline(&r.err) > 0;
    mutant::killed("step_inline_nbody.wj", "nofast-stepinline", &runner, ("the step call inlines", &inlines), &|_, m| stepinline(&m.err) == 0)
        .unwrap_or_else(|e| panic!("nofast-stepinline: still inlined: {e}"));
    let one_unit = |r: &Run| compiled_units(&r.err) == 1 && stepinline(&r.err) > 0;
    mutant::killed("step_inline_nbody.wj", "deferinl", &runner, ("one unit, the step loop, inlining the call", &one_unit), &|_, m| compiled_units(&m.err) != 1)
        .unwrap_or_else(|e| panic!("{e}"));
}

/// The live-ins of a loop come from the normal analysis (`jit/osr.rs::collect`), which reads call arguments like any
/// other operand: in the n-body program `bodies` and `dt` appear in the step loop only as the call's arguments, and
/// the call inlines. Mutant `noargnames` (debug builds) drops call arguments from the analysis: the inline is then
/// refused (an argument is not a local of the loop) and the counter shows it; stdout cannot change, since a missing
/// live-in only loses the fast path.
#[cfg(debug_assertions)]
#[test]
fn the_loop_analysis_sees_call_arguments() {
    let p = prog("step_inline_nbody.wj");
    let runner = |a: Arm| run(&p, "resolved", true, None, a, true);
    let inlines = |r: &Run| stepinline(&r.err) > 0;
    let m = mutant::killed("step_inline_nbody.wj", "noargnames", &runner, ("the step call inlines", &inlines), &|c, m| stepinline(&m.err) == 0 && m.err != c.err)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(m.out, runner(Arm::NONE).out, "a missing live-in only loses the fast path");
}

/// A judged run (no `WJ_JIT_DEBUG`: its stdout and stderr are what a mutant must change) and, for the baseline only,
/// the stderr of the same run with `WJ_JIT_DEBUG`, which shows the program reaches the mutated code.
#[cfg(debug_assertions)]
fn judged(p: &Path, hot: Option<&str>, a: Arm) -> (Run, String) {
    let debug = if a.is_baseline() { run(p, "resolved", true, hot, a, true).err } else { String::new() };
    (run(p, "resolved", true, hot, a, false), debug)
}

/// A mutant of `TABLE` (mutant, program, what the baseline's debug stderr shows, its predicate) changes the program's
/// stdout or stderr, judged on a baseline that shows the reach (`mutant::killed`).
#[cfg(debug_assertions)]
fn each_changes_its_program(table: &[(&str, &str, &str, fn(&str) -> bool)], hot: Option<&str>) {
    for (m, name, what, reach) in table {
        let p = prog(name);
        let reached = |o: &(Run, String)| reach(&o.1);
        mutant::killed(name, m, &|a| judged(&p, hot, a), (what, &reached), &|c, m| (&m.0.out, &m.0.err) != (&c.0.out, &c.0.err))
            .unwrap_or_else(|e| panic!("{e}"));
    }
}

/// Each obligation's mutant with a program whose output (stdout, stderr) it changes with the switch on.
#[cfg(debug_assertions)]
const STEP_MUTANTS: &[(&str, &str, &str, fn(&str) -> bool)] = &[
    // two vector parameters bound crosswise
    ("inlparam", "step_inline_two_vecs.wj", "the step call inlines", |e| stepinline(e) > 0),
    // the call resolves to the module function although a local closure shadows it
    ("inlshadow", "step_inline_shadow.wj", "the loop calls the shadowing closure", |e| counter(e, "closurescope") > 0 && stepinline(e) == 0),
    // a `return` in the callee lowered as the unit's exit (resumes at the call: the call runs twice)
    ("inlret", "step_inline_early_return.wj", "the inline is refused for the callee's `return`", |e| e.contains("not inlined: Return")),
    // an exit after the callee changed state resumes at the call instead of failing loudly
    ("inldirty", "step_inline_trap_after.wj", "the step call inlines", |e| stepinline(e) > 0),
];

#[cfg(debug_assertions)]
#[test]
fn every_step_inline_mutant_changes_a_program() {
    each_changes_its_program(STEP_MUTANTS, None);
}

/// Native calls (step 2a): the `callunit` counter fires for every `jit_callunit_*` program but the shadowed one, and
/// for the step-inline programs whose call is not inlined; never with the switch off; switch `nofast-callunit`
/// (debug builds) turns it off. The programs are short, so their loops enter machine code at once
/// (`WJ_JIT_LOOP_HOT=0`).
#[test]
fn the_callunit_counter_fires_exactly_for_native_calls() {
    let native = [
        "jit_callunit_return.wj",
        "jit_callunit_mutscalar.wj",
        "jit_callunit_push.wj",
        "jit_callunit_panic.wj",
        "jit_callunit_order.wj",
        "jit_callunit_recursive.wj",
        "jit_callunit_nested.wj",
        "step_inline_early_return.wj",
    ];
    for name in native {
        let r = run(&prog(name), "resolved", true, HOT0, Arm::NONE, true);
        assert!(counter(&r.err, "callunit") > 0, "{name}: no native call:\n{}", r.err);
        let off = run(&prog(name), "resolved", false, HOT0, Arm::NONE, true);
        assert_eq!(counter(&off.err, "callunit"), 0, "{name}: a native call with the switch off");
    }
    for name in ["jit_callunit_shadow.wj", "step_inline_nbody.wj"] {
        let r = run(&prog(name), "resolved", true, HOT0, Arm::NONE, true);
        assert_eq!(counter(&r.err, "callunit"), 0, "{name}: a native call where none may be:\n{}", r.err);
    }
}

#[cfg(debug_assertions)]
#[test]
fn the_callunit_gate_fires() {
    let p = prog("jit_callunit_return.wj");
    let native = |r: &Run| counter(&r.err, "callunit") > 0;
    mutant::killed("jit_callunit_return.wj", "nofast-callunit", &|a| run(&p, "resolved", true, HOT0, a, true), ("a native call", &native), &|_, m| !native(m))
        .unwrap_or_else(|e| panic!("nofast-callunit: still a native call: {e}"));
}

/// Each obligation of the native call with a program whose output (stdout, stderr) its mutant changes (loops enter
/// machine code at once).
#[cfg(debug_assertions)]
const CALL_MUTANTS: &[(&str, &str, &str, fn(&str) -> bool)] = &[
    // the caller's variables are not written to their slots before the call
    ("callnospill", "jit_callunit_mutscalar.wj", "a native call", |e| counter(e, "callunit") > 0),
    // the caller keeps its values from before the call
    ("callnoreload", "jit_callunit_mutscalar.wj", "a native call", |e| counter(e, "callunit") > 0),
    // the caller's row views survive the call
    ("callkeepviews", "jit_callunit_push.wj", "a native call", |e| counter(e, "callunit") > 0),
    // an error the call raised is dropped
    ("callswallow", "jit_callunit_panic.wj", "a native call", |e| counter(e, "callunit") > 0),
    // the call's location is not marked (the error's location and backtrace)
    ("callnomark", "jit_callunit_panic.wj", "a native call", |e| counter(e, "callunit") > 0),
];

#[cfg(debug_assertions)]
#[test]
fn every_callunit_mutant_changes_a_program() {
    each_changes_its_program(CALL_MUTANTS, HOT0);
}

/// Pure helpers (S1): the `inlinepure` counter fires for the programs whose helper inlines, never with the switch off,
/// and not for a shadowed or refused helper.
#[test]
fn the_inlinepure_counter_fires_exactly_where_a_pure_helper_inlines() {
    for name in ["jit_inline_pure_values.wj", "jit_inline_pure_trap.wj", "jit_inline_pure_coerce.wj"] {
        for hot in [None, HOT0] {
            let r = run(&prog(name), "resolved", true, hot, Arm::NONE, true);
            assert!(counter(&r.err, "inlinepure") > 0, "{name} (hot {hot:?}): not inlined:\n{}", r.err);
            let off = run(&prog(name), "resolved", false, hot, Arm::NONE, true);
            assert_eq!(counter(&off.err, "inlinepure"), 0, "{name}: inlined with the switch off");
        }
    }
    for name in ["jit_inline_pure_shadow.wj", "jit_inline_pure_refused.wj"] {
        let r = run(&prog(name), "resolved", true, HOT0, Arm::NONE, true);
        assert_eq!(counter(&r.err, "inlinepure"), 0, "{name}: a helper that must not inline did:\n{}", r.err);
    }
    // each refusal reason fires on the program built for it
    let r = run(&prog("jit_inline_pure_refused.wj"), "resolved", true, HOT0, Arm::NONE, true);
    for why in [
        "the callee mutates a parameter",
        "a callee statement or expression outside the subset",
        "a struct result",
        "not a registered module-function call",
    ] {
        assert!(r.err.contains(why), "refusal `{why}` did not fire:\n{}", r.err);
    }
    let r = run(&prog("jit_inline_pure_shadow.wj"), "resolved", true, HOT0, Arm::NONE, true);
    assert!(r.err.contains("not a registered module-function call"), "shadow refusal did not fire:\n{}", r.err);
}

#[cfg(debug_assertions)]
#[test]
fn the_inlinepure_gate_fires() {
    let p = prog("jit_inline_pure_values.wj");
    let inlines = |r: &Run| counter(&r.err, "inlinepure") > 0;
    mutant::killed("jit_inline_pure_values.wj", "nofast-inlinepure", &|a| run(&p, "resolved", true, HOT0, a, true), ("a pure helper inlines", &inlines), &|_, m| !inlines(m))
        .unwrap_or_else(|e| panic!("nofast-inlinepure: still inlined: {e}"));
}

/// Each obligation of the pure inline with a program its mutant changes (loops enter machine code at once).
/// `pureshadow` changes the output. `pureguard` and `puremut` are defence in depth: a float read of a vector of untyped
/// literals gives the same value as the converted read, and no lowered body can mutate a parameter, so they change
/// the debug verdict only (`pureguard`: the unit no longer leaves for the walker's in-place retag, `jitexit` and
/// `vecretag` drop; `puremut`: the refusal line).
#[cfg(debug_assertions)]
#[test]
fn every_pure_inline_mutant_changes_a_program() {
    let shadow: &[(&str, &str, &str, fn(&str) -> bool)] = &[(
        "pureshadow",
        "jit_inline_pure_shadow.wj",
        "the shadowed call is refused",
        |e| e.contains("not a registered module-function call"),
    )];
    each_changes_its_program(shadow, HOT0);
    let verdicts: [(&str, &str, &str, fn(&Run) -> bool); 2] = [
        ("pureguard", "jit_inline_pure_coerce.wj", "a pure helper inlines", |r| counter(&r.err, "inlinepure") > 0),
        ("puremut", "jit_inline_pure_refused.wj", "the mutating callee is refused", |r| r.err.contains("the callee mutates a parameter")),
    ];
    for (m, name, what, reach) in verdicts {
        let p = prog(name);
        let runner = |a: Arm| run(&p, "resolved", true, HOT0, a, true);
        let mutated = mutant::killed(name, m, &runner, (what, &reach), &|c, m| m.err != c.err).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(mutated.out, runner(Arm::NONE).out, "mutant `{m}` changed the output of {name}");
    }
    let r = run(&prog("jit_inline_pure_coerce.wj"), "resolved", true, HOT0, Arm::NONE, true);
    assert!(counter(&r.err, "vecretag") > 1, "the guard did not leave for a fresh literal vector:\n{}", r.err);
}
