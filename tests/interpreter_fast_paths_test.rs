//! Every fast path of the interpreter has a generic fallback that is always correct, so the parity
//! gates stay green when a fast path silently stops being taken (a guard that also matches a standard
//! library stub, a pattern that parses differently than expected...). This gate asserts each one fires
//! on the programs it was built for: `WJ_JIT_DEBUG` makes `wj run` report how often each was taken
//! (`[fast] inline N mapget N mapins N ... pushstr N`), and each count must be non-zero.
//!
//! In debug builds `WJ_JIT_MUTANT=nofast-<path>` switches one path off; the self-test shows the
//! gate then fails for that path while the program's output stays the walker's.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// (program, the fast paths it must take).
const CASES: &[(&str, &[&str])] = &[
    ("bench/interp/structs.wj", &["inline"]),
    ("bench/interp/vecpass.wj", &["vecretag"]),
    ("tests/engine_parity/vec_retag.wj", &["vecretag"]),
    ("bench/interp/hashmap.wj", &["mapjit", "mapleanget", "mapleanins", "mapleantyped"]),
    ("tests/engine_parity/kmap_intdense_sweep.wj", &["mapleanget", "mapleanins", "mapleantyped"]),
    ("tests/engine_parity/jit_map_lean.wj", &["mapleanget", "mapleanins"]),
    ("tests/engine_parity/jit_map_ops.wj", &["mapjit"]),
    ("bench/interp/sieve.wj", &["packed", "packedidx", "packedstore", "packedread", "pushinl", "pushflush"]),
    ("tests/engine_parity/jit_push_inline.wj", &["pushinl", "pushflush"]),
    ("tests/engine_parity/jit_vec_view.wj", &["packed", "packedread", "packedstore"]),
    ("bench/interp/nbody.wj", &["vecresolve", "rowview", "placeargs", "fnunit", "hoisted"]),
    ("tests/engine_parity/jit_fnunit.wj", &["fnunit"]),
    ("tests/engine_parity/jit_fnunit_boxed_params.wj", &["fnunit"]),
    ("tests/engine_parity/jit_fnunit_param_writes.wj", &["fnunit"]),
    ("tests/engine_parity/jit_row_views.wj", &["rowview"]),
    ("tests/engine_parity/jit_hoist_pairs.wj", &["rowview", "hoisted", "hoistfail"]),
    ("tests/engine_parity/jit_hoist_disqualified.wj", &["hoisted", "hoistfail"]),
    ("bench/interp/strings.wj", &["pushfmt", "lenfast", "lencmp"]),
    ("tests/engine_parity/len_cmp_cond.wj", &["lencmp"]),
    ("bench/interp/closures.wj", &["scalarpipe", "closurecreate"]),
    ("tests/engine_parity/closures_compiled.wj", &["closureenv", "closurescope", "closurecreate", "closurecopy"]),
    ("tests/engine_parity/scalar_pipe_taken.wj", &["scalarpipe"]),
    ("tests/engine_parity/scalar_pipe_overflow.wj", &["scalarbail"]),
    ("tests/engine_parity/str_fast.wj", &["fmt", "pushstr", "pushfmt"]),
    ("tests/engine_parity/jit_loop_inline.wj", &["inline"]),
    ("tests/engine_parity/map_get_match.wj", &["mapget", "mapins", "unboxed"]),
    ("tests/engine_parity/map_get_wild.wj", &["mapget"]),
    ("tests/engine_parity/option_arm_values.wj", &["mapget", "mapins"]),
    ("tests/engine_parity/packed_vecs.wj", &["packed"]),
    ("tests/engine_parity/match_value.wj", &["matchval"]),
    ("tests/engine_parity/method_place_args.wj", &["argcopy"]),
    ("tests/engine_parity/f32_jit_scalar_loops.wj", &["f32units"]),
    ("tests/engine_parity/f32_jit_casts.wj", &["f32units"]),
    ("tests/engine_parity/f32_jit_compare.wj", &["f32units"]),
    ("tests/engine_parity/f32_jit_fn_units.wj", &["f32units", "fnunit"]),
    ("tests/engine_parity/jit_f32_open_literals.wj", &["f32units"]),
    ("tests/engine_parity/f32_jit_containers.wj", &["f32units", "packedstore", "mapjit"]),
    ("tests/engine_parity/f32_row_views.wj", &["f32units", "rowview", "hoisted", "fnunit"]),
    ("tests/engine_parity/jit_f32_row_open_literals.wj", &["f32units", "rowview"]),
    ("tests/engine_parity/f32_nested_rows.wj", &["f32units", "rowview", "nestview", "hoisted"]),
    ("tests/engine_parity/jit_nested_row_open_literals.wj", &["f32units", "rowview", "nestview"]),
    ("tests/engine_parity/forin_struct.wj", &["forwb", "forref"]),
    ("tests/engine_parity/forin_struct_alias.wj", &["forwb", "forref"]),
    ("tests/engine_parity/f32_cell_rounded.wj", &["f32units", "f32cellround", "rowview", "hoisted", "fnunit"]),
    ("tests/engine_parity/jit_f32_cell_unrounded.wj", &["f32units", "f32cellround"]),
    ("tests/engine_parity/jit_ovf_elide_widths.wj", &["ovfelide"]),
    ("tests/engine_parity/jit_ovf_elide_next.wj", &["nextelide", "ovfelide"]),
    ("tests/engine_parity/jit_bounds_elide_accept.wj", &["boundselide", "rowview", "hoisted"]),
];

#[derive(Debug)]
struct Run {
    stdout: Vec<u8>,
    code: Option<i32>,
    counts: Vec<(String, u64)>,
}

fn run(program: &str, engine: &str, arm: Arm) -> Run {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(program);
    let mut c = Command::new(WJ);
    c.args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(&p).stdin(std::process::Stdio::null());
    arm.apply(c.env_remove("WJ_JIT").env("WJ_JIT_DEBUG", "1").env("WJ_JIT_LOOP_HOT", "0"));
    let o = c.output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    let line = err.lines().find_map(|l| l.strip_prefix("[fast] ")).unwrap_or_default().to_string();
    let words: Vec<&str> = line.split_whitespace().collect();
    let counts = words.chunks(2).filter_map(|w| Some((w.first()?.to_string(), w.get(1)?.parse().ok()?))).collect();
    Run { stdout: o.stdout, code: o.status.code(), counts }
}

fn count(r: &Run, path: &str) -> Option<u64> {
    r.counts.iter().find(|(n, _)| n == path).map(|(_, c)| *c)
}

/// The paths of `program` that did not fire.
fn silent(program: &str, paths: &[&str]) -> Vec<String> {
    let r = run(program, "resolved", Arm::NONE);
    paths.iter().filter(|p| count(&r, p).unwrap_or(0) == 0).map(|p| format!("{program}: `{p}` never taken ({:?})", r.counts)).collect()
}

#[test]
fn every_fast_path_fires_on_its_programs() {
    let mut problems = Vec::new();
    for (program, paths) in CASES {
        problems.extend(silent(program, paths));
    }
    assert!(problems.is_empty(), "fast paths that silently fell back:\n{}", problems.join("\n"));
}

/// Mutation self-test: with one path switched off the gate above fails for it, and the program still
/// prints what the walker prints (the fallback is correct, which is why only this gate can see it). The path is
/// judged on a run where it fires without the switch (`mutant::killed`).
#[test]
#[cfg(debug_assertions)]
fn the_firing_gate_notices_each_disabled_path() {
    for (program, paths) in CASES {
        let walker = run(program, "walker", Arm::NONE);
        for p in *paths {
            let mutant = format!("nofast-{p}");
            let fires = |r: &Run| count(r, p).unwrap_or(0) > 0;
            let r = mutant::killed(program, &mutant, &|a| run(program, "resolved", a), (&format!("`{p}` fires"), &fires), &|_, m| !fires(m))
                .unwrap_or_else(|e| panic!("{program}: `{mutant}` did not stop `{p}`: {e}"));
            assert_eq!((&r.stdout, r.code), (&walker.stdout, walker.code), "{program} under `{mutant}` differs from the walker");
        }
    }
}

/// A shape with more nested struct fields than the 64 a nested row view can name is refused (`rows::fill_nested`): no
/// nested view is built (`nestview` stays 0), the loops run closure-side and the output is the walker's. The wide shape
/// used to shift `RowPlan::used` by 64 or more (a panic in debug builds, a wrong bit in release ones).
#[test]
fn a_shape_with_more_than_64_nested_structs_gets_no_nested_view() {
    let program = "tests/engine_parity/jit_nested_row_wide_shape.wj";
    let walker = run(program, "walker", Arm::NONE);
    let r = run(program, "resolved", Arm::NONE);
    assert_eq!((&r.stdout, r.code), (&walker.stdout, walker.code), "{program}: output differs from the walker");
    assert!(!r.stdout.is_empty() && r.code == Some(0), "{program}: did not run to the end");
    assert_eq!(count(&r, "nestview").unwrap_or(0), 0, "{program}: a nested view was built for a 66-nested shape: {:?}", r.counts);
}

/// The call-site retag (`resolved/expr.rs::retag_arg`) retags a LOCAL once: a thousand calls with the same local are
/// one retag, not a thousand (docs/design/interp-soundness/vecretag.md). Exact counts of `vecretag` per program.
#[test]
fn the_vector_retag_happens_once_per_local() {
    const RETAG: &[(&str, u64)] = &[
        ("bench/interp/vecpass.wj", 1),
        ("tests/engine_parity/vec_retag.wj", 4),
        ("tests/engine_parity/vec_retag_int.wj", 2),
    ];
    for (program, want) in RETAG {
        let r = run(program, "resolved", Arm::NONE);
        assert_eq!(count(&r, "vecretag"), Some(*want), "{program}: {:?}", r.counts);
    }
}

/// The downstream vector shapes (tests/engine_parity/vec_shape_*.wj, 100k elements, 20 calls): exact `vecretag` counts.
/// A: annotated empty vec + literal pushes passed to a `Vec<float>` formal: one retag, not twenty. B: a second hop
/// through another function: no second retag. C: a vec returned from a function is already typed: none. D: the caller
/// pushes a literal between calls: one retag, and the pushes keep the body packed (`packed` counts each push that ends
/// packed: base build 16, with the literal-adopts-the-element-type store 36). E: four literal-built locals, one retag each.
/// F, G: element stores and a struct field: none.
#[test]
fn the_downstream_vector_shapes_retag_at_most_once() {
    const SHAPES: &[(&str, u64)] = &[
        ("a", 1),
        ("b", 1),
        ("c", 0),
        ("d", 1),
        ("e", 4),
        ("f", 0),
        ("g", 0),
    ];
    for (shape, want) in SHAPES {
        let program = format!("tests/engine_parity/vec_shape_{shape}.wj");
        let r = run(&program, "resolved", Arm::NONE);
        assert_eq!(count(&r, "vecretag"), Some(*want), "{program}: {:?}", r.counts);
    }
    let d = run("tests/engine_parity/vec_shape_d.wj", "resolved", Arm::NONE);
    assert_eq!(count(&d, "packed"), Some(36), "a literal pushed into a typed packed vector must keep it packed: {:?}", d.counts);
    // float, i32 and u8 vectors: every literal push into a typed packing stays packed (8 pushes; the base build keeps 6)
    let a = run("tests/engine_parity/vec_shape_adopt.wj", "resolved", Arm::NONE);
    assert_eq!(count(&a, "packed"), Some(8), "{:?}", a.counts);
}

/// The typed scalar pipeline (`scalar_pipe.rs`) is a speculation with a boxed fallback: each program below holds
/// the exact number of chains it drained typed and of chains that started typed and met an element it hands to the
/// boxed path (a guard that stops declining, or a bail that stops happening, changes a count). The outputs of the
/// same programs are held to the walker's by the engine parity corpus.
#[test]
fn the_scalar_pipeline_takes_and_declines_exactly_these_chains() {
    // (program, drained typed, started typed and bailed)
    const PIPE: &[(&str, u64, u64)] = &[
        ("tests/engine_parity/scalar_pipe_taken.wj", 9, 0),
        ("tests/engine_parity/scalar_pipe_effects.wj", 0, 0),
        ("tests/engine_parity/scalar_pipe_capmut.wj", 5, 0),
        ("tests/engine_parity/scalar_pipe_overflow.wj", 1, 2),
        ("tests/engine_parity/scalar_pipe_divzero.wj", 0, 2),
        ("tests/engine_parity/scalar_pipe_take.wj", 0, 0),
        ("tests/engine_parity/scalar_pipe_nonscalar.wj", 2, 0),
        ("tests/engine_parity/scalar_pipe_widths.wj", 2, 2),
        ("tests/engine_parity/scalar_pipe_sum.wj", 5, 0),
        ("tests/engine_parity/scalar_pipe_sum_order.wj", 0, 2),
        ("tests/engine_parity/scalar_pipe_sum_overflow.wj", 1, 1),
    ];
    let mut problems = Vec::new();
    for (program, taken, bailed) in PIPE {
        let r = run(program, "resolved", Arm::NONE);
        let got = (count(&r, "scalarpipe").unwrap_or(0), count(&r, "scalarbail").unwrap_or(0));
        if got != (*taken, *bailed) {
            problems.push(format!("{program}: (typed drains, bails) = {got:?}, expected {:?}", (taken, bailed)));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// A call whose `edit` parameters name the same place never reaches a function unit: `wj check` refuses it (WJ0219), so the
/// program does not run. The unit's own alias guard (`osr::enter_body`, `params_alias`) stays as a second line.
#[test]
fn function_units_never_see_aliased_parameters() {
    let program = "tests/diagnostics_oracle/check/edit_args_alias_vec.wj";
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(program);
    let o = Command::new(WJ)
        .arg("check")
        .arg(&p)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout);
    assert!(
        !o.status.success() && err.contains("WJ0219"),
        "{program}: the aliased calls are not refused:\n{err}"
    );
}

/// A `for` loop over a vector of structs is compiled code in every form (`resolved/forloop.rs`,
/// docs/design/interp-soundness/for-in-struct.md): a program made of such loops runs no walker island, where each loop
/// whose variable writes through, and each loop over a boxed local, used to be one.
#[test]
fn struct_for_loops_are_not_walker_islands() {
    // what is left runs once per call of its function and is no loop: a typed `Vec::new()` binding, a clock read, the
    // tail expression returning a boxed local (the kernel's `integrate` alone was 50 islands, one per frame)
    for (program, ceiling) in [("tests/engine_parity/forin_struct.wj", 7), ("bench/interp/scaling/gen/1x/ecsf32.wj", 4)] {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(program);
        let mut c = Command::new(WJ);
        c.args(["run", "--interpret", "--no-lint", "--engine", "resolved"]).arg(&p).stdin(std::process::Stdio::null());
        Arm::NONE.apply(c.env_remove("WJ_JIT").env_remove("WJ_JIT_LOOP_HOT").env("WJ_JIT_DEBUG", "1"));
        let o = c.output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        let line = err.lines().find_map(|l| l.strip_prefix("[fallback] ")).unwrap_or_default().to_string();
        let words: Vec<&str> = line.split_whitespace().collect();
        let at = words.iter().position(|w| *w == "island").unwrap_or_else(|| panic!("{program}: no island count in `{line}`"));
        let islands: u64 = words[at + 1].parse().unwrap();
        assert!(islands <= ceiling, "{program}: a loop ran as a walker island ({islands} > {ceiling}): {line}");
    }
}

/// The lean map helpers (`jit/rt.rs::lean_map`) serve integer-keyed maps only: a program whose maps have string keys
/// or struct values never counts one (its lookups run in the closure engine), and the same program with every lean
/// helper switched off in a debug build still prints what the walker prints.
#[test]
fn the_lean_map_helpers_decline_other_shapes() {
    let r = run("tests/engine_parity/map_get_wild.wj", "resolved", Arm::NONE);
    assert_eq!((count(&r, "mapleanget").unwrap_or(0), count(&r, "mapleanins").unwrap_or(0)), (0, 0), "{:?}", r.counts);
}

/// Typed integer arrays (`kmap.rs` IntDense) hold 64-bit signed values under integer keys only: the lean helpers answer
/// from one for the kernel's map and never for i32 / u64 values or negative keys (those maps stay on the ordinary store).
#[test]
fn typed_arrays_are_only_for_64_bit_signed_int_values_and_keys_in_range() {
    let r = run("tests/engine_parity/kmap_intdense_widths.wj", "resolved", Arm::NONE);
    assert!(count(&r, "mapleanget").unwrap_or(0) > 0, "{:?}", r.counts);
    assert_eq!(count(&r, "mapleantyped").unwrap_or(0), 0, "{:?}", r.counts);
}

/// Run `source` as a program of its own under `engine`; (stdout, stderr, exit code, killed by a signal).
fn run_source(source: &str, engine: &str, arm: Arm) -> (String, String, Option<i32>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("wj-fp-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("t.wj");
    std::fs::write(&p, source).unwrap();
    let mut c = Command::new(WJ);
    c.args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(&p).current_dir(&dir).stdin(std::process::Stdio::null());
    arm.apply(c.env_remove("WJ_JIT"));
    let o = c.output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned(), o.status.code())
}

/// A `for` over a native value that is not a receiver and has no items is an error naming its type, in both engines
/// (guard 6 of docs/design/interp-declared-type-guards.md). `as_iter` and `to_items` used to send such a native to
/// each other until the stack overflowed (the process died on a signal: `code` is `None`).
const NON_ITERABLE_NATIVES: &[(&str, &str, &str)] = &[
    ("use std::time::Instant", "Instant::now()", "Instant"),
    ("use std::time::Duration", "Duration::from_secs(1)", "Duration"),
    ("use std::sync::Mutex", "Mutex::new(1)", "Mutex"),
    ("use std::sync::Condvar", "Condvar::new()", "Condvar"),
    ("use std::sync::mpsc", "mpsc::channel::<i64>().0", "Sender"),
    ("use std::thread", "thread::spawn(|| 1)", "JoinHandle"),
];

/// The loop runs over a generic parameter, so it reaches the interpreter's guard: `wj check` judges a loop only by a
/// declared type (WJ0210, `tests/for_not_iterable_test.rs`) and never reports a generic parameter, so `require_clean`
/// passes this program and the native's type is known only at run time. A loop over `let t = Instant::now()` is
/// stopped by WJ0210 before the interpreter starts and would not exercise the guard at all.
fn loop_over_native(import: &str, expr: &str) -> String {
    format!("{import}\n\nfn count<T>(t: T) -> int {{\n    let mut n = 0\n    for x in t {{\n        n += 1\n    }}\n    n\n}}\n\nfn main() {{\n    println(\"${{count({expr})}}\")\n}}\n")
}

/// The interpreter's error for a `for` over the native `ty` (not the front end's WJ0210, which never runs it).
fn runtime_not_iterable(err: &str, ty: &str) -> bool {
    err.contains(&format!("`{ty}` is not iterable")) && !err.contains("WJ0210")
}

#[test]
fn a_for_over_a_native_that_is_not_iterable_is_an_error_not_a_crash() {
    for (import, expr, ty) in NON_ITERABLE_NATIVES {
        let src = loop_over_native(import, expr);
        for engine in ["walker", "resolved"] {
            let (out, err, code) = run_source(&src, engine, Arm::NONE);
            assert!(code.is_some(), "{ty} under {engine}: the process died on a signal (stack overflow)\n{err}");
            assert!(out.is_empty() && code != Some(0), "{ty} under {engine}: the loop ran: {out:?}");
            assert!(runtime_not_iterable(&err, ty), "{ty} under {engine}: no runtime `{ty}` is not iterable error:\n{err}");
        }
    }
}

/// A receiver is still iterated (by its type), and `Instant` is the program that overflowed before the fix.
#[test]
fn a_receiver_is_iterated_by_type() {
    let src = "use std::sync::mpsc\n\nfn main() {\n    let (tx, rx) = mpsc::channel::<i64>()\n    tx.send(4)\n    tx.send(5)\n    drop(tx)\n    let mut s = 0\n    for x in rx {\n        s += x\n    }\n    println(\"${s}\")\n}\n";
    for engine in ["walker", "resolved"] {
        let (out, err, code) = run_source(src, engine, Arm::NONE);
        assert_eq!((out.trim(), code), ("9", Some(0)), "{engine}: {err}");
    }
}

/// Mutation self-test (debug builds): sending a non-iterable native back to `to_items` again is the crash. The
/// unmutated run of the same program must end in the interpreter's error, so the mutant is judged on a program that
/// reaches `as_iter` (a front-end stop would make the mutant look killed or survived for the wrong reason).
#[test]
#[cfg(debug_assertions)]
fn the_native_iteration_gate_notices_the_old_recursion() {
    let src = loop_over_native("use std::time::Instant", "Instant::now()");
    let guarded = |o: &(String, String, Option<i32>)| o.2.is_some() && runtime_not_iterable(&o.1, "Instant");
    let reach = ("the interpreter's own `Instant` is not iterable error", &guarded as &dyn Fn(&_) -> bool);
    mutant::killed("a loop over Instant", "iternative", &|a| run_source(&src, "resolved", a), reach, &|_, m| !guarded(m)).unwrap_or_else(|e| panic!("{e}"));
}

// ---- loops that hand their compilation to their function's unit (`OsrSite::defer_to_body`) ----
//
// The cases above run with `WJ_JIT_LOOP_HOT=0`, where every unit is entered at its first chance and there is nothing to
// defer. These run at the default hotness, where a loop with few iterations per call would otherwise be compiled on its
// own (and again inside the function's unit a few hundred calls later).

/// (stderr's `[jit]` and `[fast]` lines, stdout, exit code) of one run at the default hotness.
type Hot = (String, Vec<u8>, Option<i32>);

fn run_hot(program: &str, engine: &str, arm: Arm) -> Hot {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(program);
    let mut c = Command::new(WJ);
    c.args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(&p).stdin(std::process::Stdio::null());
    arm.apply(c.env_remove("WJ_JIT").env_remove("WJ_JIT_LOOP_HOT").env("WJ_JIT_DEBUG", "1"));
    let o = c.output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr).lines().filter(|l| l.starts_with("[jit]") || l.starts_with("[fast]")).collect::<Vec<_>>().join("\n");
    (err, o.stdout, o.status.code())
}

fn fast_count(report: &str, path: &str) -> u64 {
    let line = report.lines().find_map(|l| l.strip_prefix("[fast] ")).unwrap_or_default();
    let words: Vec<&str> = line.split_whitespace().collect();
    words.chunks(2).find(|w| w.first() == Some(&path)).and_then(|w| w.get(1)?.parse().ok()).unwrap_or(0)
}

/// Loops of `report` that were compiled as loops (`[jit] loop <file>:<line>: compiled`).
fn loop_units(report: &str) -> usize {
    report.lines().filter(|l| l.starts_with("[jit] loop ") && l.ends_with(": compiled")).count()
}

const DEFER: &str = "tests/engine_parity/jit_loop_defer.wj";
const DEFER_ONCE: &str = "tests/engine_parity/jit_loop_defer_once.wj";
const DEFER_UNIT: &str = "tests/engine_parity/jit_loop_defer_unit.wj";
const DEFER_REFUSED: &str = "tests/engine_parity/jit_loop_defer_refused.wj";

#[test]
fn hot_loops_of_a_recurring_function_hand_over_to_its_unit() {
    let (report, out, code) = run_hot(DEFER, "resolved", Arm::NONE);
    let walker = run_hot(DEFER, "walker", Arm::NONE);
    assert_eq!((&out, code), (&walker.1, walker.2), "the output is the walker's");
    assert!(fast_count(&report, "loopdefer") >= 3, "loops that defer to their unit: {report}");
    assert!(fast_count(&report, "fnunit") >= 3, "the function units that took over: {report}");
}

#[test]
fn a_function_called_once_keeps_its_loop_compiled_where_it_is_hot() {
    let (report, out, code) = run_hot(DEFER_ONCE, "resolved", Arm::NONE);
    let walker = run_hot(DEFER_ONCE, "walker", Arm::NONE);
    assert_eq!((&out, code), (&walker.1, walker.2));
    assert_eq!(fast_count(&report, "loopdefer"), 0, "{report}");
    assert_eq!(loop_units(&report), 1, "{report}");
}

#[test]
fn a_refused_function_unit_defers_a_loop_once_and_the_loop_is_compiled_after() {
    let (report, out, code) = run_hot(DEFER_REFUSED, "resolved", Arm::NONE);
    let walker = run_hot(DEFER_REFUSED, "walker", Arm::NONE);
    assert_eq!((&out, code), (&walker.1, walker.2));
    assert_eq!(fast_count(&report, "loopdefer"), 1, "{report}");
    assert_eq!(loop_units(&report), 1, "{report}");
}

#[test]
fn the_deferral_switch_restores_the_loop_units() {
    // the debug-only switch of the firing gate (`nofast-<path>`): the loops are compiled one by one again
    if cfg!(debug_assertions) {
        let defers = |r: &Hot| fast_count(&r.0, "loopdefer") >= 3;
        let kill = |_: &Hot, m: &Hot| fast_count(&m.0, "loopdefer") == 0 && loop_units(&m.0) >= 3;
        let (_, out, code) = mutant::killed(DEFER, "nofast-loopdefer", &|a| run_hot(DEFER, "resolved", a), ("loops defer to their unit", &defers), &kill)
            .unwrap_or_else(|e| panic!("{e}"));
        let walker = run_hot(DEFER, "walker", Arm::NONE);
        assert_eq!((&out, code), (&walker.1, walker.2));
    }
}

/// Mutation self-test (debug builds, `WJ_JIT_MUTANT`): each obligation of the deferral changes a count, never an output.
/// `deferearly`: no call-count precondition, so a function called once defers its loop to a unit that is never entered.
/// `deferagain`: no once-only flag, so a loop whose function unit is always refused is never compiled.
#[test]
#[cfg(debug_assertions)]
fn every_obligation_of_the_deferral_is_load_bearing() {
    // (program, mutant, what the baseline shows, its predicate, the kill)
    type Pred = fn(&Hot) -> bool;
    const OBLIGATIONS: &[(&str, &str, &str, Pred, Pred)] = &[
        // the loop of a function called once is compiled where it is hot, and nothing defers
        (DEFER_ONCE, "deferearly", "one loop unit, no deferral", |c| loop_units(&c.0) == 1 && fast_count(&c.0, "loopdefer") == 0, |m| fast_count(&m.0, "loopdefer") >= 1),
        // the loop defers once to a unit that is refused, then is compiled
        (DEFER_REFUSED, "deferagain", "one deferral, then one loop unit", |c| loop_units(&c.0) == 1 && fast_count(&c.0, "loopdefer") == 1, |m| {
            fast_count(&m.0, "loopdefer") > 1 && loop_units(&m.0) == 0
        }),
        // the loop that ran hot first has a unit of its own and keeps it
        (DEFER_UNIT, "deferunit", "the loop's own unit, no deferral", |c| loop_units(&c.0) >= 1 && fast_count(&c.0, "loopdefer") == 0, |m| fast_count(&m.0, "loopdefer") >= 1),
    ];
    for (program, m, what, reach, kill) in OBLIGATIONS {
        let (_, out, code) = mutant::killed(program, m, &|a| run_hot(program, "resolved", a), (what, reach), &|_, mutated| kill(mutated)).unwrap_or_else(|e| panic!("{e}"));
        let walker = run_hot(program, "walker", Arm::NONE);
        assert_eq!((&out, code), (&walker.1, walker.2), "a mutant changes no output");
    }
}
