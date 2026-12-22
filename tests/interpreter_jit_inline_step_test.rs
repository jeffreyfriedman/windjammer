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

#[derive(Debug)]
struct Run {
    out: String,
    err: String,
    code: Option<i32>,
}

/// `step`: the switch; `hot`: `WJ_JIT_LOOP_HOT`; `arm`: the mutant (`tests/common/mutant.rs`); `debug`: `WJ_JIT_DEBUG`.
fn run(p: &Path, engine: &str, step: bool, hot: Option<&str>, arm: Arm, debug: bool) -> Run {
    run_env(p, engine, step, hot, arm, debug, &[])
}

/// `run` with more environment variables.
fn run_env(p: &Path, engine: &str, step: bool, hot: Option<&str>, arm: Arm, debug: bool, env: &[(&str, &str)]) -> Run {
    let mut c = Command::new(WJ);
    for v in ["WJ_JIT", "WJ_JIT_LOOP_HOT", "WJ_JIT_DEBUG", "WJ_JIT_INLINE_STEP", "WJ_JIT_SHADOW_CHECK", "WJ_DEBUG_FRAME_LIMIT"] {
        c.env_remove(v);
    }
    c.envs(env.iter().copied());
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
    // an internal error (a failed shadow or table check) is the finding, not the missing counters it causes
    assert!(!err.contains("shadow store mismatch") && !err.contains("internal: parameter table"), "{err}");
    let line = err.lines().find_map(|l| l.strip_prefix("[fast] ")).unwrap_or_else(|| panic!("no [fast] line:\n{err}"));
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

/// A cycle of two functions recursing until the interpreter refuses a call. `touch` inlines into `dive`'s loop with
/// the switch on; both calls are statements of one block, `touch(xs)` at 14:14 and `dive(xs)` at 15:13. Line 1 and
/// the rest of `main` are each program's own (`depth_limit`, `frame_limit`).
const CYCLE: &str = "

fn touch(xs: Vec<int>) {
    let mut j = 0
    while j < 1 {
        xs[0] = 1
        j += 1
    }
}

fn dive(xs: Vec<int>) -> int {
    let mut i = 0
    while i < 2 {
        touch(xs)
        dive(xs)
        i += 1
    }
    i
}

fn main() {
    let mut xs: Vec<int> = Vec::new()
    xs.push(0)
    println(\"diving\")
";

/// The two call sites of the cycle (`line:col`, the source excerpt's line): the only places the recursion may stop.
const TOUCH: (&str, &str) = ("14:14", " 14 |         touch(xs)");
const DIVE: (&str, &str) = ("15:13", " 15 |         dive(xs)");

const OVERFLOW: &str = "stack overflow: recursion too deep for the interpreter stack";

/// The cycle at the byte limit: the recursion runs in a task (a 256 MiB stack, so the run is short).
fn depth_limit() -> String {
    format!("use std::thread{CYCLE}    let h = thread::spawn(move || dive(xs))\n    h.join()\n    println(\"done\")\n}}\n")
}

/// The cycle on the main thread, for a run under `WJ_DEBUG_FRAME_LIMIT` (tasks keep the byte limit).
#[cfg(debug_assertions)]
fn frame_limit() -> String {
    format!("// recursion on the main thread{CYCLE}    let n = dive(xs)\n    println(\"done ${{n}}\")\n}}\n")
}

/// stderr without its backtrace frame lines (`  <n>: `<fn>` at <file>:<line>:<col>`), for failure messages: each
/// engine reaches the byte limit with its own number of frames.
fn without_frames(err: &str) -> String {
    err.lines().filter(|l| !l.trim_start().split_once(": `").is_some_and(|(n, rest)| n.parse::<u64>().is_ok() && rest.contains("` at "))).collect::<Vec<_>>().join("\n")
}

/// The `line:col` of the panic report's location in `file` (`panicked at <path>/<file>:<line>:<col>:`, the failing call).
fn failing_site<'e>(err: &'e str, file: &str) -> Option<&'e str> {
    let named = format!("{file}:");
    let line = err.lines().find(|l| l.contains("panicked at ")).or_else(|| err.lines().find(|l| l.contains(&named)))?;
    let rest = &line[line.find(&named)? + named.len()..];
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != ':').unwrap_or(rest.len());
    Some(rest[..end].trim_end_matches(':'))
}

/// Where the recursion stops at the byte limit is not part of the contract (`docs/testing/INTERPRETER_CONTRACT.md`):
/// each engine and build reaches the limit with its own frame sizes, so the first call to find no room may be either
/// call of the cycle. Everything else is: the panic text, the failing call being one of the cycle's two (named), the
/// output (`main` goes on after the task fails), the exit status (0), and no crash; for the walker and the resolved
/// engine with the switch on and off, at the default hotness and with every loop eager.
#[test]
fn the_recursion_limit_stops_a_cycle_at_one_of_its_calls() {
    let dir = tempfile::TempDir::new().unwrap();
    let p = dir.path().join("step_inline_depth_limit.wj");
    std::fs::write(&p, depth_limit()).unwrap();
    let w = run(&p, "walker", false, None, Arm::NONE, false);
    // the panic is the task's: `h.join()` hands it back as a value the program ignores (as a Rust join does), so `main`
    // goes on, prints `done` and exits 0; the error report on stderr is the task's
    assert_eq!((w.code, w.out.as_str()), (Some(0), "diving\ndone\n"), "walker: the task's panic did not leave `main` running:\n{}", without_frames(&w.err));
    let (code, out) = (w.code, w.out.clone());
    let arms = [(false, None), (false, HOT0), (true, None), (true, HOT0)];
    let runs = [("walker".to_string(), w)].into_iter().chain(arms.into_iter().map(|(step, hot)| {
        (format!("resolved, switch {}, hot {hot:?}", if step { "on" } else { "off" }), run(&p, "resolved", step, hot, Arm::NONE, false))
    }));
    for (what, r) in runs {
        let shown = without_frames(&r.err);
        assert!(r.err.contains(OVERFLOW), "{what}: not the depth error:\n{shown}");
        let site = failing_site(&r.err, "step_inline_depth_limit.wj");
        let call = [TOUCH, DIVE].into_iter().find(|(at, _)| site == Some(*at));
        assert!(call.is_some_and(|(_, line)| r.err.contains(line)), "{what}: the failing call {site:?} is not `touch(xs)` at 14:14 or `dive(xs)` at 15:13:\n{shown}");
        assert_eq!(r.out, out, "{what}: stdout differs from the walker's");
        assert_eq!(r.code, code, "{what}: exit status differs from the walker's");
        for crash in ["has overflowed its stack", "interpreter thread crashed", "RUST_BACKTRACE", "internal:"] {
            assert!(!r.err.contains(crash), "{what}: crashed (`{crash}`):\n{shown}");
        }
    }
    let r = run(&p, "resolved", true, None, Arm::NONE, true);
    assert!(stepinline(&r.err) > 0, "the step call did not inline:\n{}", without_frames(&r.err));
}

/// A run of `frame_limit()` with `WJ_DEBUG_FRAME_LIMIT` (`FRAMES` nested calls): the recursion stops at a frame count,
/// the same in every engine and build.
#[cfg(debug_assertions)]
fn run_frames(p: &Path, engine: &str, step: bool, hot: Option<&str>, arm: Arm, debug: bool) -> Run {
    run_env(p, engine, step, hot, arm, debug, &[("WJ_DEBUG_FRAME_LIMIT", FRAMES)])
}

/// Far more than the 64 frames `stack_room` keeps in reserve without a byte limit, far fewer than a stack holds.
#[cfg(debug_assertions)]
const FRAMES: &str = "300";

/// The fix's claim, independent of frame sizes: an inlined step call never runs past the point where the real call
/// would refuse. Under a frame limit (debug builds), the calls of one level check the same depth, so the first to be
/// refused is `touch(xs)` in every engine. With the switch on, the unit that inlines `touch` refuses to run where its
/// frames might not fit (`osr::execute`, counted as `stackrefused`), so the closures run the call and it checks. Mutant
/// `stepinlnoroom` drops that check for a unit that inlines a step call: the inlined `touch` then runs at the depth
/// the real call refuses, and the run stops at `dive(xs)` instead.
#[cfg(debug_assertions)]
#[test]
fn an_inlined_step_call_checks_the_depth_as_the_call_does() {
    let dir = tempfile::TempDir::new().unwrap();
    let p = dir.path().join("step_inline_frame_limit.wj");
    std::fs::write(&p, frame_limit()).unwrap();
    let file = "step_inline_frame_limit.wj";
    let w = run_frames(&p, "walker", false, None, Arm::NONE, false);
    let arms = [(false, None), (false, HOT0), (true, None), (true, HOT0)];
    let runs = [("walker".to_string(), w)].into_iter().chain(arms.into_iter().map(|(step, hot)| {
        (format!("resolved, switch {}, hot {hot:?}", if step { "on" } else { "off" }), run_frames(&p, "resolved", step, hot, Arm::NONE, false))
    }));
    for (what, r) in runs {
        assert!(r.err.contains(OVERFLOW), "{what}: not the depth error:\n{}", r.err);
        assert_eq!(failing_site(&r.err, file), Some(TOUCH.0), "{what}: the recursion did not stop at `touch(xs)`:\n{}", r.err);
        assert!(r.err.contains(TOUCH.1), "{what}: no excerpt of `touch(xs)`:\n{}", r.err);
        assert_eq!(r.out, "diving\n", "{what}: stdout");
    }
    let runner = |a: Arm| run_frames(&p, "resolved", true, HOT0, a, true);
    let refused = |r: &Run| counter(&r.err, "stackrefused") > 0 && stepinline(&r.err) > 0 && failing_site(&r.err, file) == Some(TOUCH.0);
    let m = mutant::killed(file, "stepinlnoroom", &runner, ("the inlining unit refuses to run without room, the run stops at `touch(xs)`", &refused), &|c, m| {
        failing_site(&m.err, file) != failing_site(&c.err, file)
    })
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(failing_site(&m.err, file), Some(DIVE.0), "the inlined `touch` ran past the limit, so `dive(xs)` is refused:\n{}", m.err);
    assert_eq!(counter(&m.err, "stackrefused"), 0, "{}", m.err);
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
    // every mutant is judged, and the failure lists all that survived, so one run shows the whole picture
    let mut failures = Vec::new();
    for (m, name, what, reach) in table {
        let p = prog(name);
        let reached = |o: &(Run, String)| reach(&o.1);
        if let Err(e) = mutant::killed(name, m, &|a| judged(&p, hot, a), (what, &reached), &|c, m| (&m.0.out, &m.0.err) != (&c.0.out, &c.0.err)) {
            failures.push(format!("{m}: {e}"));
        }
    }
    assert!(failures.is_empty(), "{} of {} mutants not killed:\n{}", failures.len(), table.len(), failures.iter().map(|f| f.lines().next().unwrap_or("").to_string()).collect::<Vec<_>>().join("\n"));
}

/// Each obligation's mutant with a program whose output (stdout, stderr) it changes with the switch on.
#[cfg(debug_assertions)]
const STEP_MUTANTS: &[(&str, &str, &str, fn(&str) -> bool)] = &[
    // two vector parameters bound crosswise
    ("inlparam", "step_inline_two_vecs.wj", "the step call inlines", |e| stepinline(e) > 0),
    // the call resolves to the module function although a local closure shadows it
    ("inlshadow", "step_inline_shadow.wj", "the loop calls the shadowing closure", |e| counter(e, "closurescope") > 0 && stepinline(e) == 0),
    // an exit after the callee changed state resumes at the call instead of failing loudly
    ("inldirty", "step_inline_trap_after.wj", "the step call inlines", |e| stepinline(e) > 0),
    // an expression argument evaluated in the callee's frame (its names are the callee's parameters)
    ("inlargscope", "step_inline_argexpr.wj", "an expression argument is bound", |e| counter(e, "inlargexpr") > 0),
    // a mutated scalar parameter bound to the caller's variable itself: an exit inside the callee resumes at the call
    // with the variable already written, and the call runs the write again
    ("inlparamalias", "step_inline_mutscalar_trap.wj", "a mutated scalar parameter is bound", |e| counter(e, "inlmutparam") > 0),
    // the caller's variable never receives the parameter's last value
    ("inlnocopyout", "step_inline_mutscalar.wj", "a mutated scalar parameter is bound", |e| counter(e, "inlmutparam") > 0),
    // the same after a `return`: the copy-out runs at the call's join, which every `return` reaches
    (
        "inlnocopyout",
        "step_inline_return_mutscalar.wj",
        "a mutated scalar parameter is bound and a `return` inlined",
        |e| counter(e, "inlmutparam") > 0 && counter(e, "inlreturn") > 0,
    ),
    // one local passed to two mutated parameters, each bound as its own copy: one write is lost
    ("inlaliasok", "step_inline_args_refused.wj", "the aliased call is refused", |e| e.contains("one local is passed to two parameters the callee mutates")),
    // a field place passed to a mutated parameter bound as a copy: the write never reaches the field
    (
        "inlfieldplace",
        "step_inline_args_refused.wj",
        "the field-place call is refused",
        |e| e.contains("is a field or index place of a parameter the callee mutates"),
    ),
];

#[cfg(debug_assertions)]
#[test]
fn every_step_inline_mutant_changes_a_program() {
    each_changes_its_program(STEP_MUTANTS, None);
}

/// A mutant table's row: the mutant, its program, what the baseline's debug stderr shows, and the predicate on it.
#[cfg(debug_assertions)]
type MutantRow = (&'static str, &'static str, &'static str, fn(&str) -> bool);

/// The shadow stores' mutants (`jit/shadow.rs`), each with a program whose stderr it changes: the debug-build check's
/// mismatch replaces the loud error of the exit inside the callee.
///
/// These are killed by the check only, not by program output. That is enough for this stage: nothing reads a callee
/// slot yet (an exit with a callee part resumes before the call, or fails loudly), so no program output can differ.
/// Before resuming inside the callee uses the slots, each must also be killed by output
/// (docs/design/interp-soundness/inline-exit.md).
#[cfg(debug_assertions)]
const SHADOW_MUTANTS: &[MutantRow] = &[
    // an assignment's store is left out (a `let`'s stays): the other branch's or the previous step's value is in the
    // buffer at the exit
    ("dropstore", "step_inline_shadow_stale.wj", "an exit inside the inlined call is taken", |e| counter(e, "calleeexit") > 0),
    // the callee's second variable gets the first one's slot: `p` and `q` share it
    ("reuseslot", "step_inline_shadow_two_live.wj", "an exit inside the inlined call is taken", |e| counter(e, "calleeexit") > 0),
    // pass B's prune drops the assignments' stores it keeps: `v`'s branch value is missing at the exit of the unit
    // whose callee loop is versioned
    ("dropkeptb", "step_inline_shadow_passb.wj", "a versioned loop runs and an exit inside the inlined call is taken", |e| {
        counter(e, "calleeexit") > 0 && counter(e, "hoisted") > 0 && e.contains("shadow stores (pass B)")
    }),
    // the callee's exit lists the variables of a helper inlined into it, which belong to the nested frame
    ("inlpurepath", "step_inline_resume_helper.wj", "an exit inside the inlined call is taken with a helper inlined in it", |e| counter(e, "calleeexit") > 0),
    // the parameter table's mutated struct: its first two fields read from each other's variables
    ("inlstructfield", "step_inline_resume_matrix.wj", "an exit with every kind of parameter is taken", |e| counter(e, "paramcheck") > 0),
    // an integer parameter rebuilt as an i64 whatever its declared width
    ("inlwidth", "step_inline_resume_matrix.wj", "an exit with every kind of parameter is taken", |e| counter(e, "paramcheck") > 0),
    // an f32 parameter rebuilt as an f64
    ("inlf32as64", "step_inline_resume_matrix.wj", "an exit with every kind of parameter is taken", |e| counter(e, "paramcheck") > 0),
    // a scalar place parameter's cell is the caller's variable (the table and the callee's scope disagree)
    ("inlplacecell", "step_inline_resume_matrix.wj", "an exit with every kind of parameter is taken", |e| counter(e, "paramcheck") > 0),
    // the table leaves out a mutated struct's last field: the table is incomplete, not wrong in any cell it has
    ("inlfieldcell", "step_inline_resume_matrix.wj", "an exit with every kind of parameter is taken", |e| counter(e, "paramcheck") > 0),
    // the table has no entry for one of several scalar parameters passed by value (`small`, `scale`, `k`)
    ("inlentry", "step_inline_resume_matrix.wj", "an exit with every kind of parameter is taken", |e| counter(e, "paramcheck") > 0),
    // the callee declares a parameter its parameter scope does not bind: the check reports it, it is not skipped
    ("inlmissingparam", "step_inline_resume_matrix.wj", "an exit with every kind of parameter is taken", |e| counter(e, "paramcheck") > 0),
];

#[cfg(debug_assertions)]
#[test]
fn every_shadow_store_mutant_changes_a_program() {
    each_changes_its_program(SHADOW_MUTANTS, HOT0);
}

/// Every exit inside an inlined call finds each callee variable in scope in its spill-buffer slot (debug builds check
/// it at the exit): values defined before the callee's first state change, an argument temporary, a local never read
/// again but printed by a trap, a variable redefined in a callee loop, one defined on either branch, two live at once.
/// The run still ends in the loud error (resuming inside the callee comes later).
#[test]
fn shadow_stores_hold_every_callee_value_an_exit_needs() {
    for name in [
        "step_inline_shadow_reach.wj",
        "step_inline_shadow_trap_locals.wj",
        "step_inline_shadow_loop.wj",
        "step_inline_shadow_stale.wj",
        "step_inline_shadow_two_live.wj",
        "step_inline_shadow_passb.wj",
        "step_inline_resume_matrix.wj",
        "step_inline_resume_helper.wj",
    ] {
        let p = prog(name);
        let w = run(&p, "walker", false, None, Arm::NONE, false);
        let off = run(&p, "resolved", false, None, Arm::NONE, false);
        assert_eq!((&off.out, &off.err, off.code), (&w.out, &w.err, w.code), "{name}: switch off differs from the walker");
        for hot in [None, HOT0] {
            let on = run(&p, "resolved", true, hot, Arm::NONE, true);
            assert!(counter(&on.err, "calleeexit") > 0, "{name} (hot {hot:?}): no exit inside the inlined call:\n{}", on.err);
            assert!(!on.err.contains("shadow store mismatch") && !on.err.contains("internal: parameter table"), "{name} (hot {hot:?}):\n{}", on.err);
            assert!(on.err.contains("WJ_JIT_INLINE_STEP"), "{name} (hot {hot:?}): no loud error:\n{}", on.err);
        }
    }
}

/// The same check in any build (release builds run it under the test switch `WJ_JIT_SHADOW_CHECK`, off by default):
/// every exit inside an inlined call is checked (`shadowcheck`), with no mismatch, and pass B lowers the versioned
/// program's unit with its kept stores. The mutants themselves are compiled out of release builds (`WJ_JIT_MUTANT` is
/// honored in debug builds only), so killing them stays with `every_shadow_store_mutant_changes_a_program`.
#[test]
fn the_shadow_check_switch_checks_every_exit_inside_an_inlined_call() {
    let check = [("WJ_JIT_SHADOW_CHECK", "1")];
    // each program with the number of table cells its exits compare (`paramcheck`). A callee whose parameters are all
    // handles has none (a handle is its own value; C2 checks its kind). `jit_hoist_scalar_store.wj` is 0 today because
    // the inlined call is `run(...)`, which takes handles only, and the stage-3 error ends the program at its first
    // exit, before `overrun` (a by-value `int`) runs: the count changes when C2 lets the program continue.
    for (name, cells) in [
        ("step_inline_shadow_reach.wj", 2),
        ("step_inline_shadow_trap_locals.wj", 2),
        ("step_inline_shadow_loop.wj", 1),
        ("step_inline_shadow_stale.wj", 1),
        ("step_inline_shadow_two_live.wj", 1),
        ("step_inline_shadow_passb.wj", 1),
        ("step_inline_resume_matrix.wj", 6),
        ("step_inline_resume_helper.wj", 1),
        ("jit_fnunit_trap_glue.wj", 0),
        ("jit_fnunit_trap_loop2.wj", 0),
        ("jit_fnunit_trap_oob.wj", 0),
        ("jit_loop_defer_trap.wj", 0),
        ("jit_fnunit_alias.wj", 0),
        ("jit_hoist_scalar_store.wj", 0),
    ] {
        let on = run_env(&prog(name), "resolved", true, HOT0, Arm::NONE, true, &check);
        let exits = counter(&on.err, "calleeexit");
        assert!(exits > 0 && counter(&on.err, "shadowcheck") == exits, "{name}: an exit inside the call went unchecked:\n{}", on.err);
        assert!(!on.err.contains("shadow store mismatch") && !on.err.contains("internal: parameter table"), "{name}:\n{}", on.err);
        assert_eq!(counter(&on.err, "paramcheck"), cells, "{name}: table cells compared:\n{}", on.err);
        assert!(!on.err.contains("internal: callee exit lists"), "{name}:\n{}", on.err);
        if name == "step_inline_shadow_passb.wj" {
            assert!(counter(&on.err, "hoisted") > 0 && on.err.contains("shadow stores (pass B)"), "{name}: not lowered in pass B:\n{}", on.err);
        }
    }
    // off by default in release builds; the switch never changes what the program prints
    let p = prog("step_inline_shadow_passb.wj");
    let off = run(&p, "resolved", true, HOT0, Arm::NONE, true);
    assert_eq!(counter(&off.err, "shadowcheck") > 0, cfg!(debug_assertions), "{}", off.err);
    let (a, b) = (run(&p, "resolved", true, HOT0, Arm::NONE, false), run_env(&p, "resolved", true, HOT0, Arm::NONE, false, &check));
    assert_eq!((&a.out, &a.err, a.code), (&b.out, &b.err, b.code));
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
            let r = run(&prog(name), "resolved", true, hot, Arm::NONE, true);
            assert!(counter(&r.err, counter_name) > 0, "{name} (hot {hot:?}): no {counter_name}:\n{}", r.err);
            let off = run(&prog(name), "resolved", false, hot, Arm::NONE, true);
            assert_eq!(counter(&off.err, counter_name), 0, "{name}: {counter_name} with the switch off");
        }
    }
    for name in ["step_inline_nbody.wj", "step_inline_args_refused.wj"] {
        let r = run(&prog(name), "resolved", true, HOT0, Arm::NONE, true);
        for c in ["inlargexpr", "inlmutparam"] {
            assert_eq!(counter(&r.err, c), 0, "{name}: {c} where it must not fire:\n{}", r.err);
        }
    }
    // each refusal reason fires on the program built for it (one loop per call)
    let r = run(&prog("step_inline_args_refused.wj"), "resolved", true, HOT0, Arm::NONE, true);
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
        let w = run(&p, "walker", false, None, Arm::NONE, false);
        let fires = |r: &Run| counter(&r.err, gate) > 0;
        let refused = format!("(nofast-{gate})");
        let r = mutant::killed(name, &format!("nofast-{gate}"), &|a| run(&p, "resolved", true, HOT0, a, true), ("the binding fires", &fires), &|_, m| {
            !fires(m) && m.err.contains(&refused)
        })
        .unwrap_or_else(|e| panic!("nofast-{gate}: still bound, or no refusal line: {e}"));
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
            let r = run(&prog(name), "resolved", true, hot, Arm::NONE, true);
            assert!(counter(&r.err, "inlreturn") > 0, "{name} (hot {hot:?}): the return was not inlined:\n{}", r.err);
            assert!(stepinline(&r.err) > 0, "{name} (hot {hot:?}): the call was not inlined:\n{}", r.err);
            let off = run(&prog(name), "resolved", false, hot, Arm::NONE, true);
            assert_eq!(counter(&off.err, "inlreturn"), 0, "{name}: inlined with the switch off");
        }
    }
    for name in ["step_inline_nbody.wj", "step_inline_two_vecs.wj"] {
        let r = run(&prog(name), "resolved", true, None, Arm::NONE, true);
        assert_eq!(counter(&r.err, "inlreturn"), 0, "{name}: no return to inline:\n{}", r.err);
    }
    let r = run(&prog("step_inline_return_value.wj"), "resolved", true, HOT0, Arm::NONE, true);
    assert!(r.err.contains("a `return` with a value inside an inlined call"), "refusal did not fire:\n{}", r.err);
    assert_eq!(counter(&r.err, "inlreturn"), 0, "{}", r.err);
}

/// Firing gate (debug builds): `nofast-inlreturn` keeps the return refused, so the call is native and prints the same.
#[cfg(debug_assertions)]
#[test]
fn the_inlreturn_gate_fires() {
    let p = prog("step_inline_early_return.wj");
    let runner = |a: Arm| run(&p, "resolved", true, HOT0, a, true);
    let inlined = |r: &Run| counter(&r.err, "inlreturn") > 0;
    let r = mutant::killed("step_inline_early_return.wj", "nofast-inlreturn", &runner, ("an inlined return", &inlined), &|_, m| {
        !inlined(m) && stepinline(&m.err) == 0 && counter(&m.err, "callunit") > 0
    })
    .unwrap_or_else(|e| panic!("nofast-inlreturn: still inlined, or the call is not native: {e}"));
    assert_eq!(r.out, runner(Arm::NONE).out);
}

/// Each obligation of the early return with a program its mutant changes (stdout, stderr). Every program is first
/// shown to reach the code the mutant changes, with the mutant off: the `inlreturn` counter for the jump, the refusal
/// line for a `return` with a value.
#[cfg(debug_assertions)]
#[test]
fn every_early_return_mutant_changes_a_program() {
    let muts: &[(&str, &str, &str, fn(&str) -> bool)] = &[
        // the return as the unit's exit: it resumes at the call after a store, so the run fails loudly
        ("inlret", "step_inline_early_return.wj", "an inlined return", |e| counter(e, "inlreturn") > 0),
        // the return goes on with the callee's next statement
        ("inlretfall", "step_inline_early_return.wj", "an inlined return", |e| counter(e, "inlreturn") > 0),
        ("inlretfall", "step_inline_return_loop.wj", "an inlined return", |e| counter(e, "inlreturn") > 0),
        // a `return` with a value inlined as a jump: the value is not evaluated (its failure is lost)
        (
            "inlretval",
            "step_inline_return_value.wj",
            "the `return` with a value is refused",
            |e| e.contains("a `return` with a value inside an inlined call"),
        ),
    ];
    for hot in [None, HOT0] {
        each_changes_its_program(muts, hot);
    }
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
/// `pureshadow` changes the output. `pureguard` and `puremut` are defense in depth: a float read of a vector of untyped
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

/// The hoisted vector guard: `vbindhoist` fires where a loop keeps the guarded vector invariant, never with the switch
/// off, and not for loops that replace the vector or push to it (`jit_inline_pure_hoist_refused.wj`), whose helper
/// still inlines with its per-call guard.
#[test]
fn the_vbindhoist_counter_fires_exactly_where_the_loop_keeps_the_vector() {
    for name in ["jit_inline_pure_hoist.wj", "jit_inline_pure_hoist_trap.wj", "jit_inline_pure_coerce.wj"] {
        for hot in [None, HOT0] {
            let r = run(&prog(name), "resolved", true, hot, Arm::NONE, true);
            assert!(counter(&r.err, "vbindhoist") > 0, "{name} (hot {hot:?}): guard not hoisted:\n{}", r.err);
            let off = run(&prog(name), "resolved", false, hot, Arm::NONE, true);
            assert_eq!(counter(&off.err, "vbindhoist"), 0, "{name}: hoisted with the switch off");
        }
    }
    for hot in [None, HOT0] {
        let r = run(&prog("jit_inline_pure_hoist_refused.wj"), "resolved", true, hot, Arm::NONE, true);
        assert_eq!(counter(&r.err, "vbindhoist"), 0, "a loop that changes the vector hoisted its guard:\n{}", r.err);
        assert!(counter(&r.err, "inlinepure") > 0, "the refused program no longer inlines:\n{}", r.err);
    }
    // a fresh vector of untyped literals per round of the outer loop: the first check of each inner run still leaves
    let r = run(&prog("jit_inline_pure_hoist.wj"), "resolved", true, HOT0, Arm::NONE, true);
    assert!(counter(&r.err, "vecretag") >= 4, "the hoisted guard did not re-check per run:\n{}", r.err);
}

/// Firing gate and mutant of the hoisted guard (debug builds). `nofast-vbindhoist` keeps every guard per call.
/// `vbindany` hoists regardless of the loop's facts: after an untyped literal is pushed to an empty vector mid-run the
/// guard no longer leaves for the walker's retag (the read gives the same value, so only `jitexit`/`vecretag` change).
#[cfg(debug_assertions)]
#[test]
fn the_vbindhoist_gate_and_mutant_fire() {
    let p = prog("jit_inline_pure_hoist.wj");
    let hoisted = |r: &Run| counter(&r.err, "vbindhoist") > 0;
    mutant::killed("jit_inline_pure_hoist.wj", "nofast-vbindhoist", &|a| run(&p, "resolved", true, HOT0, a, true), ("a hoisted guard", &hoisted), &|_, m| !hoisted(m))
        .unwrap_or_else(|e| panic!("nofast-vbindhoist: still hoisted: {e}"));
    // the mutant changes counters only (and none on `jit_inline_pure_hoist.wj`, whose loops all keep their vectors):
    // the baselines show the hoisting code live (`vbindhoist` fires there) and, on the program judged, the per-call
    // guard leaving for the walker's retag
    let r = run(&p, "resolved", true, HOT0, Arm::NONE, true);
    assert!(hoisted(&r), "jit_inline_pure_hoist.wj does not hoist a guard:\n{}", r.err);
    let p = prog("jit_inline_pure_hoist_refused.wj");
    let runner = |a: Arm| run(&p, "resolved", true, HOT0, a, true);
    let reach = |r: &Run| counter(&r.err, "inlinepure") > 0 && counter(&r.err, "vecretag") > 0;
    let m = mutant::killed("jit_inline_pure_hoist_refused.wj", "vbindany", &runner, ("the per-call guard leaves for the retag", &reach), &|c, m| {
        hoisted(m) && m.err != c.err && counter(&m.err, "vecretag") < counter(&c.err, "vecretag")
    })
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(m.out, runner(Arm::NONE).out, "vbindany changes counters only here");
}
