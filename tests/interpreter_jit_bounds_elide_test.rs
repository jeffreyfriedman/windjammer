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

//! Row bounds checks left out where they cannot fire (`src/interpreter/resolved/jit/bounds_elide.rs`, counters
//! `boundselide`, `boundsslow`). `tests/engine_parity/jit_bounds_elide_accept.wj` reads and writes `v[j]` under
//! `while j < n` with `n` an immutable `let n = v.len()`, at each counter width and start, through an index hoisted to
//! an inner loop, in the nbody shape and with a `continue` before the increment: every unit elides and prints what the
//! walker prints. Each `tests/engine_parity/jit_bounds_elide_refused_*.wj` program breaks one condition of the proof
//! and really indexes out of range, in the first, the middle and the last iteration of its versioned loop: the check
//! stays (statically: `boundselide` is 0; or at the preheader: `boundsslow` counts the slow copies) and the run is the
//! walker's error. A mutant of each condition elides the check there; debug builds keep every elided check as an
//! oracle that leaves with `internal: bounds`, so the mutated run shows that error instead of the walker's.

#[path = "common/mutant.rs"]
mod mutant;
#[path = "common/scratch.rs"]
mod scratch;

use mutant::Arm;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// `WJ_JIT_LOOP_HOT=0`: every loop enters machine code on its first iteration.
const HOT0: Option<&str> = Some("0");

const ACCEPT: &str = "jit_bounds_elide_accept.wj";

/// The functions of the accept program (one unit each, every one elides).
const ACCEPT_UNITS: u64 = 9;

/// No bound proved: `n` is no length (and exceeds it), the loop breaks first. The fast copy runs with its checks.
const NOLEN: &str = "jit_bounds_elide_nolen_break.wj";

/// A live-in `k` declared `-1` (F6: not eligible). Its fast copy keeps the check, so the preheader compares nothing
/// for it and never sends it to the slow copy; with `k` declared `0` (`decl_variant`) the same loop elides.
const DECL: &str = "jit_bounds_elide_decl_neg.wj";

/// How a refused program keeps its check.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Keep {
    /// Nothing is elided (`boundselide` 0).
    Static,
    /// The preheader's compare fails and the slow copy runs (`boundsslow` > 0).
    Preheader,
    /// The unit refuses the loop (no fast copy runs, nothing is elided).
    Unlowered,
}

/// (program, how it keeps the check, the mutants each of which kills it (`a+b`: switched on together), the mutants it
/// survives, the step-inline switch of the judged runs).
type Refused = (&'static str, Keep, &'static [&'static str], &'static [&'static str], bool);

const REFUSED: &[Refused] = &[
    ("jit_bounds_elide_refused_le.wj", Keep::Static, &["bndle"], &[], false),
    ("jit_bounds_elide_refused_or.wj", Keep::Static, &["bndor"], &[], false),
    ("jit_bounds_elide_refused_after_inc.wj", Keep::Static, &["bndtop"], &[], false),
    ("jit_bounds_elide_refused_after_inc_hoist.wj", Keep::Static, &["bndtop", "bndhoist"], &[], false),
    ("jit_bounds_elide_refused_defs.wj", Keep::Static, &["bnddefs"], &[], false),
    ("jit_bounds_elide_refused_white.wj", Keep::Static, &["bndwhite"], &[], false),
    // `k` turns negative through a back edge after the versioned loop: eligible by F6, the preheader's compare fails
    ("jit_bounds_elide_refused_nnp.wj", Keep::Preheader, &["bndnnp"], &[], false),
    // `k` reset to a negative value before the preheader: not eligible (F6); `bnddecl` only moves it to the slow copy
    ("jit_bounds_elide_refused_decl.wj", Keep::Static, &[], &["bnddecl"], false),
    ("jit_bounds_elide_refused_nninit.wj", Keep::Static, &["bndnninit"], &[], false),
    ("jit_bounds_elide_refused_name.wj", Keep::Static, &["bndname"], &[], false),
    ("jit_bounds_elide_refused_mut.wj", Keep::Static, &["bndmut"], &[], false),
    // the length rule and the preheader's compare guard each other: each mutant alone sends the program to the slow copy
    // (`bndguard` is killed only here: the machine code cannot shrink a `Vec`, so between `let n = v.len()` and the
    // preheader no lowered statement can make `n` exceed the length)
    ("jit_bounds_elide_refused_len.wj", Keep::Static, &["bndlen+bndguard"], &["bndlen", "bndguard"], false),
    ("jit_bounds_elide_refused_slot.wj", Keep::Static, &["bndslot+bndguard"], &["bndslot", "bndguard"], false),
    // the syntax rule and the walker's slot kind guard each other (the walker boxes `j` handed to a writing callee)
    ("jit_bounds_elide_refused_alias.wj", Keep::Static, &["bndalias+bndboxed"], &["bndalias", "bndboxed"], true),
    // the source rule for a call in the condition: `bndcond_elides_without_a_visible_change`
    ("jit_bounds_elide_refused_cond.wj", Keep::Static, &[], &[], false),
    ("jit_bounds_elide_refused_grid.wj", Keep::Unlowered, &[], &[], false),
];

/// The iterations of the versioned loop (5 elements) in which a refused program indexes out of range.
const AT: [u32; 3] = [0, 2, 4];

fn prog(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine_parity").join(name)
}

/// A program to run: one of the corpus, or an edited copy in a directory of its own, which goes when the copy does.
struct Program {
    path: PathBuf,
    _dir: Option<Scratch>,
}

impl Program {
    fn copy(file: &str, text: &str) -> Program {
        let dir = Scratch::new("jit-bounds-elide");
        let path = dir.join(file);
        std::fs::write(&path, text).unwrap();
        Program {
            path,
            _dir: Some(dir),
        }
    }
}

impl std::ops::Deref for Program {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

/// `name` with `let at = 0` replaced by `at`.
fn variant(name: &str, at: u32) -> Program {
    let src = std::fs::read_to_string(prog(name)).unwrap();
    assert!(src.contains("    let at = 0\n"), "{name}: no `let at = 0`");
    Program::copy(
        &format!("{}_{at}.wj", name.trim_end_matches(".wj")),
        &src.replace("    let at = 0\n", &format!("    let at = {at}\n")),
    )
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

/// The tests of this file run at once and derive the same programs. A copy belongs to its caller: while one test's `wj`
/// reads it, no other test may rewrite it (a rewrite empties the file first, and `wj` then reports `No main() function
/// found`) or remove it.
#[test]
fn a_program_copy_is_private_to_its_caller() {
    let (name, ..) = REFUSED[0];
    let pairs = [
        (variant(name, 2), variant(name, 2)),
        (decl_variant(), decl_variant()),
    ];
    for (mine, other) in pairs {
        assert_ne!(*mine, *other, "two callers share one file");
        drop(other);
        assert!(
            std::fs::read_to_string(&*mine)
                .unwrap()
                .contains("fn main()"),
            "another caller's copy took mine with it"
        );
    }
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

/// The `DECL` program with `k` declared `0`.
fn decl_variant() -> Program {
    let src = std::fs::read_to_string(prog(DECL)).unwrap();
    assert!(
        src.contains("let mut k: i64 = -1\n"),
        "{DECL}: no `let mut k: i64 = -1`"
    );
    Program::copy(
        "decl_zero.wj",
        &src.replace("let mut k: i64 = -1\n", "let mut k: i64 = 0\n"),
    )
}

/// Every program and every out-of-range iteration of the refused ones.
fn all_programs() -> Vec<(String, Program)> {
    let mut v: Vec<(String, Program)> = [ACCEPT, NOLEN, DECL]
        .iter()
        .map(|n| {
            (
                n.to_string(),
                Program {
                    path: prog(n),
                    _dir: None,
                },
            )
        })
        .collect();
    v.push(("decl_zero".to_string(), decl_variant()));
    for (name, ..) in REFUSED {
        v.extend(AT.iter().map(|&at| (format!("{name} (at {at})"), variant(name, at))));
    }
    v
}

/// The programs print what the walker prints (stdout, stderr with the error and its location, exit status) with the
/// step-inline switch on and off, at the default hotness and with every loop eager.
#[test]
fn bounds_elide_programs_match_the_walker() {
    for (name, p) in all_programs() {
        let w = run(&p, "walker", false, None, Arm::NONE, false);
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

/// The accept program and the break program finish; every refused program indexes out of range in the walker, in each
/// iteration it is run for (so a check that is wrongly dropped there shows).
#[test]
fn the_edges_are_reached() {
    for name in [ACCEPT, NOLEN, DECL] {
        let w = run(&prog(name), "walker", false, None, Arm::NONE, false);
        assert_eq!(w.code, Some(0), "{name}: {}", w.err);
    }
    for (name, ..) in REFUSED {
        for at in AT {
            let w = run(&variant(name, at), "walker", false, None, Arm::NONE, false);
            assert!(w.err.contains("index out of bounds"), "{name} (at {at}): the walker does not index out of range:\n{}", w.err);
            assert_ne!(w.code, Some(0), "{name} (at {at})");
        }
    }
}

/// Every unit of the accept program elides and no preheader compare fails; the refused programs elide nothing or run
/// the slow copy; the break program elides nothing and runs its fast copy (no bounds fact, so no compare).
#[test]
fn the_counters_fire_exactly_where_the_checks_cannot_fire() {
    for step in [false, true] {
        let r = run(&prog(ACCEPT), "resolved", step, HOT0, Arm::NONE, true);
        assert_eq!(counter(&r.err, "boundselide"), ACCEPT_UNITS, "accept (switch {step}): not every unit elides:\n{}", r.err);
        assert_eq!(counter(&r.err, "boundsslow"), 0, "accept (switch {step}): a preheader compare failed:\n{}", r.err);
        assert!(counter(&r.err, "hoisted") > 0, "accept (switch {step}): no fast copy ran:\n{}", r.err);
        let r = run(&prog(NOLEN), "resolved", step, HOT0, Arm::NONE, true);
        assert_eq!(counter(&r.err, "boundselide"), 0, "{NOLEN} (switch {step}): elided:\n{}", r.err);
        assert!(counter(&r.err, "hoisted") > 0, "{NOLEN} (switch {step}): the fast copy never ran:\n{}", r.err);
        for c in ["hoistfail", "boundsslow"] {
            assert_eq!(counter(&r.err, c), 0, "{NOLEN} (switch {step}): `{c}`:\n{}", r.err);
        }
        for &(name, keep, ..) in REFUSED {
            for at in AT {
                let r = run(&variant(name, at), "resolved", step, HOT0, Arm::NONE, true);
                assert!(compiled_units(&r.err) > 0, "{name}: no loop compiled:\n{}", r.err);
                let what = format!("{name} (at {at}, switch {step})");
                match keep {
                    Keep::Static => {
                        assert_eq!(counter(&r.err, "boundselide"), 0, "{what}: elided:\n{}", r.err);
                        // `alias` reaches machine code only through the step-inline switch
                        if step || !name.contains("alias") {
                            assert!(counter(&r.err, "hoisted") > 0, "{what}: no fast copy ran:\n{}", r.err);
                        }
                    }
                    Keep::Preheader => assert!(counter(&r.err, "boundsslow") > 0, "{what}: no slow copy:\n{}", r.err),
                    Keep::Unlowered => assert_eq!(counter(&r.err, "boundselide"), 0, "{what}: elided:\n{}", r.err),
                }
            }
        }
    }
}

/// F6: a `k` declared negative is not eligible. Its versioned loop elides nothing, never takes the slow edge, and runs
/// its fast copy exactly as often as the same program with `k` declared `0`, which elides.
#[test]
fn a_negative_start_takes_no_slow_edge() {
    for step in [false, true] {
        let neg = run(&prog(DECL), "resolved", step, HOT0, Arm::NONE, true);
        let zero = run(&decl_variant(), "resolved", step, HOT0, Arm::NONE, true);
        let what = format!("{DECL} (switch {step})");
        for c in ["boundselide", "boundsslow"] {
            assert_eq!(counter(&neg.err, c), 0, "{what}: `{c}`:\n{}", neg.err);
        }
        assert!(counter(&zero.err, "boundselide") > 0, "{what}, `k` 0: not elided:\n{}", zero.err);
        assert_eq!(counter(&zero.err, "boundsslow"), 0, "{what}, `k` 0: a slow copy ran:\n{}", zero.err);
        let hoisted = counter(&neg.err, "hoisted");
        assert!(hoisted > 0, "{what}: no fast copy ran:\n{}", neg.err);
        assert_eq!(hoisted, counter(&zero.err, "hoisted"), "{what}: the fast copy ran less often than with `k` 0");
        assert_eq!(counter(&neg.err, "hoistfail"), counter(&zero.err, "hoistfail"), "{what}: the slow copy ran more often");
    }
}

/// `bnddecl` (F6 off) compares the negative `k` at the preheader again: the compare fails and the slow copy runs. The
/// output cannot change (the slow copy keeps every check, and the fast copy kept this one), so the counters judge it.
#[cfg(debug_assertions)]
#[test]
fn bnddecl_sends_a_negative_start_to_the_slow_copy() {
    let p = prog(DECL);
    let runner = |a: Arm| run(&p, "resolved", false, HOT0, a, true);
    let fast = |r: &Run| counter(&r.err, "boundsslow") == 0 && counter(&r.err, "hoisted") > 0;
    let m = mutant::killed(DECL, "bnddecl", &runner, ("the fast copy runs", &fast), &|_, m| counter(&m.err, "boundsslow") > 0)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(m.out, run(&p, "walker", false, None, Arm::NONE, false).out);
}

/// Firing gate (debug builds): `nofast-boundselide` keeps every check, and the program still prints what the walker
/// prints.
#[cfg(debug_assertions)]
#[test]
fn the_boundselide_gate_fires() {
    let p = prog(ACCEPT);
    let runner = |a: Arm| run(&p, "resolved", false, HOT0, a, true);
    let elides = |r: &Run| counter(&r.err, "boundselide") == ACCEPT_UNITS;
    let m = mutant::killed(ACCEPT, "nofast-boundselide", &runner, ("every unit elides", &elides), &|_, m| counter(&m.err, "boundselide") == 0)
        .unwrap_or_else(|e| panic!("nofast-boundselide: still elided: {e}"));
    assert_eq!(m.out, run(&p, "walker", false, None, Arm::NONE, false).out);
}

/// The judged run of a refused program (no `WJ_JIT_DEBUG`: its stdout and stderr are what a mutant must change) and
/// the stderr of the same run with `WJ_JIT_DEBUG`, which shows a loop compiled.
#[cfg(debug_assertions)]
fn judged(p: &Path, step: bool, a: Arm) -> (Run, String) {
    (run(p, "resolved", step, HOT0, a, false), run(p, "resolved", step, HOT0, a, true).err)
}

#[cfg(debug_assertions)]
fn reached(o: &(Run, String)) -> bool {
    compiled_units(&o.1) > 0 && o.0.err.contains("index out of bounds")
}

/// Each condition's mutant elides the check of the program that breaks it, in every out-of-range iteration, and the
/// debug oracle stops the run with `internal: bounds` (the walker's error is gone). Judged on a baseline whose loop
/// compiled and that indexes out of range.
#[cfg(debug_assertions)]
#[test]
fn every_bounds_elide_mutant_is_caught_by_the_oracle() {
    let mut report = Vec::new();
    for &(name, _, kills, _, step) in REFUSED {
        for m in kills {
            for at in AT {
                let p = variant(name, at);
                mutant::killed(name, m, &|a| judged(&p, step, a), ("a loop compiles and indexes out of range", &reached), &|_, m| {
                    m.0.err.contains("internal: bounds")
                })
                .unwrap_or_else(|e| panic!("(at {at}) {e}"));
            }
            report.push(format!("{m} killed by {name}"));
        }
    }
    eprintln!("{}", report.join("\n"));
}

/// The doubly guarded conditions (`len`, `slot`: the length rule and the preheader's compare; `alias`: the syntax rule
/// and the walker's slot kind) survive each single mutant, and so does `decl` under `bnddecl` (the preheader's compare
/// then sends it to the slow copy, which keeps the check). Each run is unchanged.
#[cfg(debug_assertions)]
#[test]
fn the_double_guarded_programs_survive_each_single_mutant() {
    for &(name, _, _, spares, step) in REFUSED {
        for m in spares {
            for at in AT {
                let p = variant(name, at);
                mutant::spared(name, m, &|a| judged(&p, step, a), ("a loop compiles and indexes out of range", &reached), &|c, m| {
                    (&m.0.out, &m.0.err) == (&c.0.out, &c.0.err)
                })
                .unwrap_or_else(|e| panic!("(at {at}) {e}"));
            }
        }
    }
}

/// `bndcond` (a call in a later conjunct of the condition keeps the record) cannot be killed: a fast copy calls only
/// runtime helpers that write no local (`SAFE_CALLS`; any other call abandons it), so no call it makes can change `j`.
/// The rule is kept because that list may grow. The mutant reaches the `cond` program (its check is elided) and leaves
/// the run unchanged, and it must: between the condition and the access only `SAFE_CALLS` run, so `j` still holds the
/// value the first conjunct compared below `n <= len(v)`, the element exists, and the elided check could not have fired.
/// The test therefore checks the counter (0 without the mutant, positive with it) and the equal output.
#[cfg(debug_assertions)]
#[test]
fn bndcond_elides_without_a_visible_change() {
    let name = "jit_bounds_elide_refused_cond.wj";
    for at in AT {
        let p = variant(name, at);
        mutant::spared(name, "bndcond", &|a| judged(&p, false, a), ("a loop compiles and indexes out of range", &reached), &|c, m| {
            counter(&c.1, "boundselide") == 0 && counter(&m.1, "boundselide") > 0 && (&m.0.out, &m.0.err) == (&c.0.out, &c.0.err)
        })
        .unwrap_or_else(|e| panic!("(at {at}) {e}"));
    }
}
