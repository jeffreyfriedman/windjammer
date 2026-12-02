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
//! fires exactly for the programs whose helper inlines, and its mutants change a program's output. Its vector guard
//! runs once per run of a loop that cannot change the vector (`jit/hoist.rs::vec_guard`): the `vbindhoist` counter
//! fires for `jit_inline_pure_hoist*.wj` and not for `jit_inline_pure_hoist_refused.wj`.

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
    "step_inline_argexpr.wj",
    "step_inline_mutscalar.wj",
    "step_inline_mutscalar_trap.wj",
    "step_inline_args_refused.wj",
    "step_inline_return_loop.wj",
    "step_inline_return_trap.wj",
    "step_inline_return_value.wj",
    "step_inline_return_mutscalar.wj",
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
    "jit_inline_pure_hoist.wj",
    "jit_inline_pure_hoist_trap.wj",
    "jit_inline_pure_hoist_refused.wj",
];

/// `WJ_JIT_LOOP_HOT=0`: every loop enters machine code on its first iteration.
const HOT0: Option<&str> = Some("0");

fn prog(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine_parity").join(name)
}

struct Run {
    out: String,
    err: String,
    code: Option<i32>,
}

/// `step`: the switch; `hot`: `WJ_JIT_LOOP_HOT`; `mutant`: `WJ_JIT_MUTANT`; `debug`: `WJ_JIT_DEBUG`.
fn run(p: &Path, engine: &str, step: bool, hot: Option<&str>, mutant: Option<&str>, debug: bool) -> Run {
    let mut c = Command::new(WJ);
    for v in ["WJ_JIT", "WJ_JIT_LOOP_HOT", "WJ_JIT_MUTANT", "WJ_JIT_DEBUG", "WJ_JIT_INLINE_STEP"] {
        c.env_remove(v);
    }
    if step {
        c.env("WJ_JIT_INLINE_STEP", "1");
    }
    if let Some(h) = hot {
        c.env("WJ_JIT_LOOP_HOT", h);
    }
    if let Some(m) = mutant {
        c.env("WJ_JIT_MUTANT", m);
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
        let w = run(&p, "walker", false, None, None, false);
        assert!(!w.out.is_empty(), "{name} printed nothing");
        for step in [false, true] {
            for hot in [None, Some("0")] {
                let r = run(&p, "resolved", step, hot, None, false);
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
    let w = run(&p, "walker", false, None, None, false);
    let off = run(&p, "resolved", false, None, None, false);
    assert_eq!((&off.out, &off.err, off.code), (&w.out, &w.err, w.code), "switch off: differs from the walker");
    let on = run(&p, "resolved", true, None, None, false);
    assert!(on.err.contains("WJ_JIT_INLINE_STEP"), "switch on: no loud error: {}", on.err);
    assert_ne!(on.code, Some(0));
}

#[test]
fn the_stepinline_counter_fires_exactly_where_the_callee_inlines() {
    let inlined = [
        "step_inline_nbody.wj",
        "step_inline_two_vecs.wj",
        "step_inline_struct_field.wj",
        "step_inline_trap_before.wj",
        "step_inline_argexpr.wj",
        "step_inline_mutscalar.wj",
        "step_inline_mutscalar_trap.wj",
        "step_inline_early_return.wj",
        "step_inline_return_loop.wj",
        "step_inline_return_trap.wj",
        "step_inline_return_mutscalar.wj",
    ];
    let not = [
        "step_inline_shadow.wj",
        "step_inline_effect.wj",
        "step_inline_recursion.wj",
        "step_inline_args_refused.wj",
        "step_inline_return_value.wj",
    ];
    for name in inlined {
        let r = run(&prog(name), "resolved", true, None, None, true);
        assert!(stepinline(&r.err) > 0, "{name}: the step call was not inlined:\n{}", r.err);
        let off = run(&prog(name), "resolved", false, None, None, true);
        assert_eq!(stepinline(&off.err), 0, "{name}: inlined with the switch off");
    }
    for name in not {
        let r = run(&prog(name), "resolved", true, None, None, true);
        assert_eq!(stepinline(&r.err), 0, "{name}: a call that must not inline did:\n{}", r.err);
    }
}

/// The deferral rule: with the switch on, the step loop of the n-body program is compiled on its first entry, so
/// the callee's own loops never become units: exactly one unit, the step loop, inlining the call.
#[test]
fn the_step_loop_is_the_only_unit_of_the_nbody_program() {
    let r = run(&prog("step_inline_nbody.wj"), "resolved", true, None, None, true);
    assert_eq!(compiled_units(&r.err), 1, "{}", r.err);
    assert!(stepinline(&r.err) > 0);
}

/// Firing gates (debug builds): the counter is the fast path's (`nofast-stepinline`), and the deferral rule is what
/// keeps the callee's loops from compiling first (`deferinl`).
#[cfg(debug_assertions)]
#[test]
fn the_step_inline_gates_fire() {
    let p = prog("step_inline_nbody.wj");
    let r = run(&p, "resolved", true, None, Some("nofast-stepinline"), true);
    assert_eq!(stepinline(&r.err), 0, "nofast-stepinline: still inlined");
    let r = run(&p, "resolved", true, None, Some("deferinl"), true);
    assert_ne!(compiled_units(&r.err), 1, "mutant `deferinl` survived:\n{}", r.err);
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
    let clean = run(&p, "resolved", true, None, None, true);
    assert!(stepinline(&clean.err) > 0, "{}", clean.err);
    let m = run(&p, "resolved", true, None, Some("noargnames"), true);
    assert_eq!(stepinline(&m.err), 0, "mutant `noargnames` survived:\n{}", m.err);
    assert_ne!(m.err, clean.err);
    assert_eq!(m.out, clean.out, "a missing live-in only loses the fast path");
}

/// Each obligation's mutant with a program whose output (stdout, stderr) it changes with the switch on.
#[cfg(debug_assertions)]
const STEP_MUTANTS: &[(&str, &str)] = &[
    // two vector parameters bound crosswise
    ("inlparam", "step_inline_two_vecs.wj"),
    // the call resolves to the module function although a local closure shadows it
    ("inlshadow", "step_inline_shadow.wj"),
    // an exit after the callee changed state resumes at the call instead of failing loudly
    ("inldirty", "step_inline_trap_after.wj"),
    // an expression argument evaluated in the callee's frame (its names are the callee's parameters)
    ("inlargscope", "step_inline_argexpr.wj"),
    // a mutated scalar parameter bound to the caller's variable itself: an exit inside the callee resumes at the call
    // with the variable already written, and the call runs the write again
    ("inlparamalias", "step_inline_mutscalar_trap.wj"),
    // the caller's variable never receives the parameter's last value
    ("inlnocopyout", "step_inline_mutscalar.wj"),
    // one local passed to two mutated parameters, each bound as its own copy: one write is lost
    ("inlaliasok", "step_inline_args_refused.wj"),
    // a field place passed to a mutated parameter bound as a copy: the write never reaches the field
    ("inlfieldplace", "step_inline_args_refused.wj"),
];

#[cfg(debug_assertions)]
#[test]
fn every_step_inline_mutant_changes_a_program() {
    for (mutant, name) in STEP_MUTANTS {
        let p = prog(name);
        let clean = run(&p, "resolved", true, None, None, false);
        let m = run(&p, "resolved", true, None, Some(mutant), false);
        assert_ne!((&m.out, &m.err), (&clean.out, &clean.err), "mutant `{mutant}` survived {name}");
    }
}

/// Wider arguments: the `inlargexpr` counter fires where an inlined step call binds an expression argument, and
/// `inlmutparam` where it binds a parameter the callee mutates (a copy, or a local's place copied in and out); never
/// with the switch off, and neither for the n-body program (names only, no mutated scalar).
#[test]
fn the_argument_counters_fire_exactly_where_the_wider_bindings_inline() {
    for (counter_name, name) in [
        ("inlargexpr", "step_inline_argexpr.wj"),
        ("inlmutparam", "step_inline_mutscalar.wj"),
        ("inlmutparam", "step_inline_mutscalar_trap.wj"),
        ("inlmutparam", "step_inline_return_mutscalar.wj"),
    ] {
        for hot in [None, HOT0] {
            let r = run(&prog(name), "resolved", true, hot, None, true);
            assert!(counter(&r.err, counter_name) > 0, "{name} (hot {hot:?}): no {counter_name}:\n{}", r.err);
            let off = run(&prog(name), "resolved", false, hot, None, true);
            assert_eq!(counter(&off.err, counter_name), 0, "{name}: {counter_name} with the switch off");
        }
    }
    for name in ["step_inline_nbody.wj", "step_inline_args_refused.wj"] {
        let r = run(&prog(name), "resolved", true, HOT0, None, true);
        for c in ["inlargexpr", "inlmutparam"] {
            assert_eq!(counter(&r.err, c), 0, "{name}: {c} where it must not fire:\n{}", r.err);
        }
    }
    // each refusal reason fires on the program built for it (one loop per call)
    let r = run(&prog("step_inline_args_refused.wj"), "resolved", true, HOT0, None, true);
    for why in [
        "one local is passed to two parameters the callee mutates",
        "argument 2 is a field or index place of a parameter the callee mutates",
        "argument 2 is a struct value (a copy)",
    ] {
        assert!(r.err.contains(why), "refusal `{why}` did not fire:\n{}", r.err);
    }
}

/// Firing gates (debug builds): each counter is its binding's fast path; `nofast-<name>` refuses the binding (the
/// call keeps its native route) and the program still prints what the walker prints.
#[cfg(debug_assertions)]
#[test]
fn the_argument_gates_fire() {
    for (gate, name) in [("inlargexpr", "step_inline_argexpr.wj"), ("inlmutparam", "step_inline_mutscalar.wj")] {
        let p = prog(name);
        let w = run(&p, "walker", false, None, None, false);
        let r = run(&p, "resolved", true, HOT0, Some(&format!("nofast-{gate}")), true);
        assert_eq!(counter(&r.err, gate), 0, "nofast-{gate}: still bound:\n{}", r.err);
        assert!(r.err.contains(&format!("(nofast-{gate})")), "nofast-{gate}: no refusal line:\n{}", r.err);
        assert_eq!(r.out, w.out, "nofast-{gate}: stdout differs from the walker");
    }
}

/// Early `return` (`inline_step.rs::inl_return`): a `return` without a value in an inlined callee jumps to the end of
/// the call. The `inlreturn` counter fires exactly for the programs with one, never with the switch off; a `return`
/// with a value refuses the inline (the call is native, the walker's failure at the value is kept) and says why.
#[test]
fn the_inlreturn_counter_fires_exactly_where_a_return_is_inlined() {
    for name in ["step_inline_early_return.wj", "step_inline_return_loop.wj", "step_inline_return_trap.wj", "step_inline_return_mutscalar.wj"] {
        for hot in [None, HOT0] {
            let r = run(&prog(name), "resolved", true, hot, None, true);
            assert!(counter(&r.err, "inlreturn") > 0, "{name} (hot {hot:?}): the return was not inlined:\n{}", r.err);
            assert!(stepinline(&r.err) > 0, "{name} (hot {hot:?}): the call was not inlined:\n{}", r.err);
            let off = run(&prog(name), "resolved", false, hot, None, true);
            assert_eq!(counter(&off.err, "inlreturn"), 0, "{name}: inlined with the switch off");
        }
    }
    for name in ["step_inline_nbody.wj", "step_inline_two_vecs.wj"] {
        let r = run(&prog(name), "resolved", true, None, None, true);
        assert_eq!(counter(&r.err, "inlreturn"), 0, "{name}: no return to inline:\n{}", r.err);
    }
    let r = run(&prog("step_inline_return_value.wj"), "resolved", true, HOT0, None, true);
    assert!(r.err.contains("a `return` with a value inside an inlined call"), "refusal did not fire:\n{}", r.err);
    assert_eq!(counter(&r.err, "inlreturn"), 0, "{}", r.err);
}

/// Firing gate (debug builds): `nofast-inlreturn` keeps the return refused, so the call is native and prints the same.
#[cfg(debug_assertions)]
#[test]
fn the_inlreturn_gate_fires() {
    let p = prog("step_inline_early_return.wj");
    let clean = run(&p, "resolved", true, HOT0, None, true);
    assert!(counter(&clean.err, "inlreturn") > 0, "the program does not reach an inlined return:\n{}", clean.err);
    let r = run(&p, "resolved", true, HOT0, Some("nofast-inlreturn"), true);
    assert_eq!(counter(&r.err, "inlreturn"), 0, "nofast-inlreturn: still inlined");
    assert_eq!(stepinline(&r.err), 0, "nofast-inlreturn: the call was still inlined");
    assert!(counter(&r.err, "callunit") > 0, "nofast-inlreturn: the call is not native:\n{}", r.err);
    assert_eq!(r.out, clean.out);
}

/// Each obligation of the early return with a program its mutant changes (stdout, stderr). Every program is first
/// shown to reach the code the mutant changes, with the mutant off: the `inlreturn` counter for the jump, the refusal
/// line for a `return` with a value.
#[cfg(debug_assertions)]
#[test]
fn every_early_return_mutant_changes_a_program() {
    let muts: &[(&str, &str, &str)] = &[
        // the return as the unit's exit: it resumes at the call after a store, so the run fails loudly
        ("inlret", "step_inline_early_return.wj", "inlreturn"),
        // the return goes on with the callee's next statement
        ("inlretfall", "step_inline_early_return.wj", "inlreturn"),
        ("inlretfall", "step_inline_return_loop.wj", "inlreturn"),
        // a `return` with a value inlined as a jump: the value is not evaluated (its failure is lost)
        ("inlretval", "step_inline_return_value.wj", "a `return` with a value inside an inlined call"),
    ];
    for (mutant, name, reach) in muts {
        let p = prog(name);
        let probe = run(&p, "resolved", true, HOT0, None, true);
        let reached = match counter_opt(&probe.err, reach) {
            Some(n) => n > 0,
            None => probe.err.contains(reach),
        };
        assert!(reached, "{name} does not reach `{reach}` (mutant `{mutant}` would be judged on nothing):\n{}", probe.err);
        for hot in [None, HOT0] {
            let clean = run(&p, "resolved", true, hot, None, false);
            let m = run(&p, "resolved", true, hot, Some(mutant), false);
            assert_ne!((&m.out, &m.err), (&clean.out, &clean.err), "mutant `{mutant}` survived {name} (hot {hot:?})");
        }
    }
}

/// Counter `name` of a `WJ_JIT_DEBUG` run's `[fast]` line, if `name` is a counter.
#[cfg(debug_assertions)]
fn counter_opt(err: &str, name: &str) -> Option<u64> {
    let line = err.lines().find_map(|l| l.strip_prefix("[fast] "))?;
    let mut words = line.split_whitespace();
    while let Some(w) = words.next() {
        if w == name {
            return words.next().and_then(|n| n.parse().ok());
        }
    }
    None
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
        "step_inline_return_value.wj",
    ];
    for name in native {
        let r = run(&prog(name), "resolved", true, HOT0, None, true);
        assert!(counter(&r.err, "callunit") > 0, "{name}: no native call:\n{}", r.err);
        let off = run(&prog(name), "resolved", false, HOT0, None, true);
        assert_eq!(counter(&off.err, "callunit"), 0, "{name}: a native call with the switch off");
    }
    for name in ["jit_callunit_shadow.wj", "step_inline_nbody.wj"] {
        let r = run(&prog(name), "resolved", true, HOT0, None, true);
        assert_eq!(counter(&r.err, "callunit"), 0, "{name}: a native call where none may be:\n{}", r.err);
    }
}

#[cfg(debug_assertions)]
#[test]
fn the_callunit_gate_fires() {
    let r = run(&prog("jit_callunit_return.wj"), "resolved", true, HOT0, Some("nofast-callunit"), true);
    assert_eq!(counter(&r.err, "callunit"), 0, "nofast-callunit: still a native call");
}

/// Each obligation of the native call with a program whose output (stdout, stderr) its mutant changes (loops enter
/// machine code at once).
#[cfg(debug_assertions)]
const CALL_MUTANTS: &[(&str, &str)] = &[
    // the caller's variables are not written to their slots before the call
    ("callnospill", "jit_callunit_mutscalar.wj"),
    // the caller keeps its values from before the call
    ("callnoreload", "jit_callunit_mutscalar.wj"),
    // the caller's row views survive the call
    ("callkeepviews", "jit_callunit_push.wj"),
    // an error the call raised is dropped
    ("callswallow", "jit_callunit_panic.wj"),
    // the call's location is not marked (the error's location and backtrace)
    ("callnomark", "jit_callunit_panic.wj"),
];

#[cfg(debug_assertions)]
#[test]
fn every_callunit_mutant_changes_a_program() {
    for (mutant, name) in CALL_MUTANTS {
        let p = prog(name);
        let clean = run(&p, "resolved", true, HOT0, None, false);
        let m = run(&p, "resolved", true, HOT0, Some(mutant), false);
        assert_ne!((&m.out, &m.err), (&clean.out, &clean.err), "mutant `{mutant}` survived {name}");
    }
}

/// Pure helpers (S1): the `inlinepure` counter fires for the programs whose helper inlines, never with the switch off,
/// and not for a shadowed or refused helper.
#[test]
fn the_inlinepure_counter_fires_exactly_where_a_pure_helper_inlines() {
    for name in ["jit_inline_pure_values.wj", "jit_inline_pure_trap.wj", "jit_inline_pure_coerce.wj"] {
        for hot in [None, HOT0] {
            let r = run(&prog(name), "resolved", true, hot, None, true);
            assert!(counter(&r.err, "inlinepure") > 0, "{name} (hot {hot:?}): not inlined:\n{}", r.err);
            let off = run(&prog(name), "resolved", false, hot, None, true);
            assert_eq!(counter(&off.err, "inlinepure"), 0, "{name}: inlined with the switch off");
        }
    }
    for name in ["jit_inline_pure_shadow.wj", "jit_inline_pure_refused.wj"] {
        let r = run(&prog(name), "resolved", true, HOT0, None, true);
        assert_eq!(counter(&r.err, "inlinepure"), 0, "{name}: a helper that must not inline did:\n{}", r.err);
    }
    // each refusal reason fires on the program built for it
    let r = run(&prog("jit_inline_pure_refused.wj"), "resolved", true, HOT0, None, true);
    for why in [
        "the callee mutates a parameter",
        "a callee statement or expression outside the subset",
        "a struct result",
        "not a registered module-function call",
    ] {
        assert!(r.err.contains(why), "refusal `{why}` did not fire:\n{}", r.err);
    }
    let r = run(&prog("jit_inline_pure_shadow.wj"), "resolved", true, HOT0, None, true);
    assert!(r.err.contains("not a registered module-function call"), "shadow refusal did not fire:\n{}", r.err);
}

#[cfg(debug_assertions)]
#[test]
fn the_inlinepure_gate_fires() {
    let r = run(&prog("jit_inline_pure_values.wj"), "resolved", true, HOT0, Some("nofast-inlinepure"), true);
    assert_eq!(counter(&r.err, "inlinepure"), 0, "nofast-inlinepure: still inlined");
}

/// Each obligation of the pure inline with a program its mutant changes (loops enter machine code at once).
/// `pureshadow` changes the output. `pureguard` and `puremut` are defence in depth: a float read of a vector of untyped
/// literals gives the same value as the converted read, and no lowered body can mutate a parameter, so they change
/// the debug verdict only (`pureguard`: the unit no longer leaves for the walker's in-place retag, `jitexit` and
/// `vecretag` drop; `puremut`: the refusal line).
#[cfg(debug_assertions)]
#[test]
fn every_pure_inline_mutant_changes_a_program() {
    let p = prog("jit_inline_pure_shadow.wj");
    let clean = run(&p, "resolved", true, HOT0, None, false);
    let m = run(&p, "resolved", true, HOT0, Some("pureshadow"), false);
    assert_ne!((&m.out, &m.err), (&clean.out, &clean.err), "mutant `pureshadow` survived");
    for (mutant, name) in [("pureguard", "jit_inline_pure_coerce.wj"), ("puremut", "jit_inline_pure_refused.wj")] {
        let p = prog(name);
        let clean = run(&p, "resolved", true, HOT0, None, true);
        let m = run(&p, "resolved", true, HOT0, Some(mutant), true);
        assert_ne!(m.err, clean.err, "mutant `{mutant}` survived {name}");
        assert_eq!(m.out, clean.out, "mutant `{mutant}` changed the output of {name}");
    }
    let r = run(&prog("jit_inline_pure_coerce.wj"), "resolved", true, HOT0, None, true);
    assert!(counter(&r.err, "vecretag") > 1, "the guard did not leave for a fresh literal vector:\n{}", r.err);
}

/// The hoisted vector guard: `vbindhoist` fires where a loop keeps the guarded vector invariant, never with the switch
/// off, and not for loops that replace the vector or push to it (`jit_inline_pure_hoist_refused.wj`), whose helper
/// still inlines with its per-call guard.
#[test]
fn the_vbindhoist_counter_fires_exactly_where_the_loop_keeps_the_vector() {
    for name in ["jit_inline_pure_hoist.wj", "jit_inline_pure_hoist_trap.wj", "jit_inline_pure_coerce.wj"] {
        for hot in [None, HOT0] {
            let r = run(&prog(name), "resolved", true, hot, None, true);
            assert!(counter(&r.err, "vbindhoist") > 0, "{name} (hot {hot:?}): guard not hoisted:\n{}", r.err);
            let off = run(&prog(name), "resolved", false, hot, None, true);
            assert_eq!(counter(&off.err, "vbindhoist"), 0, "{name}: hoisted with the switch off");
        }
    }
    for hot in [None, HOT0] {
        let r = run(&prog("jit_inline_pure_hoist_refused.wj"), "resolved", true, hot, None, true);
        assert_eq!(counter(&r.err, "vbindhoist"), 0, "a loop that changes the vector hoisted its guard:\n{}", r.err);
        assert!(counter(&r.err, "inlinepure") > 0, "the refused program no longer inlines:\n{}", r.err);
    }
    // a fresh vector of untyped literals per round of the outer loop: the first check of each inner run still leaves
    let r = run(&prog("jit_inline_pure_hoist.wj"), "resolved", true, HOT0, None, true);
    assert!(counter(&r.err, "vecretag") >= 4, "the hoisted guard did not re-check per run:\n{}", r.err);
}

/// Firing gate and mutant of the hoisted guard (debug builds). `nofast-vbindhoist` keeps every guard per call.
/// `vbindany` hoists regardless of the loop's facts: after an untyped literal is pushed to an empty vector mid-run the
/// guard no longer leaves for the walker's retag (the read gives the same value, so only `jitexit`/`vecretag` change).
#[cfg(debug_assertions)]
#[test]
fn the_vbindhoist_gate_and_mutant_fire() {
    let r = run(&prog("jit_inline_pure_hoist.wj"), "resolved", true, HOT0, Some("nofast-vbindhoist"), true);
    assert_eq!(counter(&r.err, "vbindhoist"), 0, "nofast-vbindhoist: still hoisted");
    let p = prog("jit_inline_pure_hoist_refused.wj");
    let clean = run(&p, "resolved", true, HOT0, None, true);
    let m = run(&p, "resolved", true, HOT0, Some("vbindany"), true);
    assert!(counter(&m.err, "vbindhoist") > 0, "vbindany: nothing hoisted:\n{}", m.err);
    assert_ne!(m.err, clean.err, "mutant `vbindany` survived");
    assert!(counter(&m.err, "vecretag") < counter(&clean.err, "vecretag"), "vbindany: the guard still leaves");
}
