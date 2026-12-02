//! The one way a test switches on an interpreter mutant (`WJ_JIT_MUTANT`; debug builds only, release builds ignore it).
//!
//! A mutant is judged on a program only after the program is shown to reach the code the mutant breaks. [`killed`]
//! and [`spared`] first run the program WITHOUT the mutant and require the caller's reach predicate on that baseline
//! (a counter that fires, the interpreter's own error text, a verdict line, the expected output); [`killed`] also
//! refuses a kill predicate that already holds on the baseline, since such a predicate cannot tell a killed mutant
//! from a program that never got there (a front-end error, a refused unit, a path not taken). A runner receives the
//! mutant only as an [`Arm`], and a test cannot build an [`Arm`] that names one: every mutant run goes through these
//! two checks. `tests/mutant_reach_gate_test.rs` fails on any other spelling of the variable under `tests/`.
//!
//! Include with `#[path = "common/mutant.rs"] mod mutant;`.
#![allow(dead_code)]

use std::fmt::Debug;
use std::process::Command;

const VAR: &str = "WJ_JIT_MUTANT";

/// The mutant setting of one run: none (a baseline, or an ordinary run), or the mutant a check is judging.
#[derive(Clone, Copy, Debug)]
pub struct Arm<'a>(Option<&'a str>);

impl<'a> Arm<'a> {
    /// No mutant; [`Arm::apply`] also clears one inherited from the environment.
    pub const NONE: Arm<'static> = Arm(None);

    /// Sets the mutant on `c`, or clears the variable for a run without one.
    pub fn apply(self, c: &mut Command) -> &mut Command {
        c.env_remove(VAR);
        if let Some(m) = self.0 {
            c.env(VAR, m);
        }
        c
    }

    /// The run without a mutant (a runner may take reach-only measurements, such as a `WJ_JIT_DEBUG` pass, here).
    pub fn is_baseline(self) -> bool {
        self.0.is_none()
    }
}

/// What the baseline must show: a description for the failure message, and the predicate.
pub type Reach<'r, O> = (&'r str, &'r dyn Fn(&O) -> bool);

fn shown<O: Debug>(o: &O) -> String {
    let s = format!("{o:?}");
    if s.len() > 6000 {
        format!("{}...", &s[..s.char_indices().nth(6000).map_or(s.len(), |(i, _)| i)])
    } else {
        s
    }
}

fn baseline<O: Debug>(program: &str, mutant: &str, run: &dyn Fn(Arm) -> O, reach: Reach<O>) -> O {
    let clean = run(Arm::NONE);
    assert!(
        (reach.1)(&clean),
        "{program} does not reach the code of mutant `{mutant}` without it ({}), so the mutant cannot be judged on it:\n{}",
        reach.0,
        shown(&clean)
    );
    clean
}

/// Runs `program` through `run` without and then with `mutant`; `Ok(mutated outcome)` when `kill(baseline, mutated)`
/// holds, `Err` naming the survivor otherwise. Panics, as a broken check, when the baseline does not show `reach` or
/// when `kill` already holds on the baseline itself.
pub fn killed<O: Debug>(program: &str, mutant: &str, run: &dyn Fn(Arm) -> O, reach: Reach<O>, kill: &dyn Fn(&O, &O) -> bool) -> Result<O, String> {
    let clean = baseline(program, mutant, run, reach);
    assert!(
        !kill(&clean, &clean),
        "{program}: the kill predicate of `{mutant}` already holds without the mutant, so it cannot tell a killed mutant from an unchanged run:\n{}",
        shown(&clean)
    );
    let m = run(Arm(Some(mutant)));
    if kill(&clean, &m) {
        Ok(m)
    } else {
        Err(format!("mutant `{mutant}` survived {program}:\n{}", shown(&m)))
    }
}

/// Runs `program` through `run` without and then with `mutant`; `Ok(mutated outcome)` when the mutated run shows
/// `reach` too and `same(baseline, mutated)` holds (the mutant leaves this program alone), `Err` otherwise. Panics
/// when the baseline does not show `reach`.
pub fn spared<O: Debug>(program: &str, mutant: &str, run: &dyn Fn(Arm) -> O, reach: Reach<O>, same: &dyn Fn(&O, &O) -> bool) -> Result<O, String> {
    let clean = baseline(program, mutant, run, reach);
    let m = run(Arm(Some(mutant)));
    if (reach.1)(&m) && same(&clean, &m) {
        Ok(m)
    } else {
        Err(format!("mutant `{mutant}` changed {program}, which it must leave alone:\n{}", shown(&m)))
    }
}
