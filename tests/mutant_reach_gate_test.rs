//! Reach gate for the interpreter's mutation self-tests (`docs/testing/INVARIANTS.md`).
//!
//! A mutant judged on a program that never reaches the mutated code survives, or is "killed", for the wrong reason: a
//! later front-end check that rejected the program once hollowed out a mutant test this way, and its sibling passed
//! vacuously. So every interpreter mutant run goes through `tests/common/mutant.rs`, whose `killed` and `spared`
//! first run the program without the mutant and require a reach predicate on it. This gate keeps it the only way: no
//! test source under `tests/` may spell the mutant variable or the hidden `--jit-mutant` flag anywhere but there.
//! The helper's own obligations are pinned below with stand-in runners (no process is started).

#[path = "common/mutant.rs"]
mod mutant;

use mutant::{killed, spared, Arm};
use std::path::{Path, PathBuf};

const HELPER: &str = "tests/common/mutant.rs";

/// The spellings that switch an interpreter mutant on (built here so this file does not spell them itself).
fn spellings() -> [String; 2] {
    [["WJ_JIT", "_MUTANT"].concat(), ["--jit", "-mutant"].concat()]
}

/// Lines of `src` (1-based) whose code, outside a `//` comment, spells a mutant switch.
fn raw_mutant_uses(src: &str) -> Vec<(usize, String)> {
    let words = spellings();
    src.lines()
        .enumerate()
        .filter(|(_, l)| {
            let code = l.split("//").next().unwrap_or_default();
            words.iter().any(|w| code.contains(w.as_str()))
        })
        .map(|(i, l)| (i + 1, l.trim().to_string()))
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for p in rd.flatten().map(|e| e.path()) {
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn mutants_are_switched_on_only_through_the_reach_checked_helper() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("tests"), &mut files);
    files.sort();
    assert!(files.len() > 500, "too few test sources found: {}", files.len());
    let mut problems = Vec::new();
    for f in &files {
        let rel = f.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        if rel == HELPER {
            continue;
        }
        let src = std::fs::read_to_string(f).unwrap_or_default();
        for (n, l) in raw_mutant_uses(&src) {
            problems.push(format!("{rel}:{n}: {l}"));
        }
    }
    assert!(
        problems.is_empty(),
        "an interpreter mutant switched on outside {HELPER}: run it through `mutant::killed` / `mutant::spared` (they require a \
         reach predicate on a baseline run), and clear the variable with `mutant::Arm::NONE.apply(&mut cmd)`:\n{}",
        problems.join("\n")
    );
    let helper = std::fs::read_to_string(root.join(HELPER)).unwrap();
    assert!(!raw_mutant_uses(&helper).is_empty(), "{HELPER} no longer sets the variable: the gate's exemption is stale");
}

/// Mutation self-test of the scan: a bypass is found in each spelling, a mention in a comment is not.
#[test]
fn the_scan_finds_a_raw_mutant_switch() {
    let [var, flag] = spellings();
    let bypass = format!("fn f(c: &mut Command) {{\n    c.env(\"{var}\", \"nan\");\n}}\n");
    assert_eq!(raw_mutant_uses(&bypass).len(), 1);
    assert_eq!(raw_mutant_uses(&format!("let e = [(\"{var}\", m)];")).len(), 1);
    assert_eq!(raw_mutant_uses(&format!("c.args([\"run\", \"{flag}\", \"nan\"]);")).len(), 1);
    assert_eq!(raw_mutant_uses(&format!("c.env_remove(\"{var}\"); // cleared")).len(), 1, "clearing goes through Arm::NONE too");
    assert!(raw_mutant_uses(&format!("//! `{var}=<name>` breaks one check\n/// see {flag}\nlet x = 1; // {var}")).is_empty());
}

// ---- the helper's obligations, with stand-in runners: the outcome is (reached, value) ----

type Out = (bool, u32);

/// A stand-in program: reaches the code when `reaches`, and the mutant (any name) changes its value.
fn program(reaches: bool) -> impl Fn(Arm) -> Out {
    move |a: Arm| (reaches, if a.is_baseline() || !reaches { 1 } else { 2 })
}

fn reached(o: &Out) -> bool {
    o.0
}

fn differs(c: &Out, m: &Out) -> bool {
    c.1 != m.1
}

#[test]
fn a_mutant_is_judged_only_on_a_program_that_reaches_it() {
    assert_eq!(killed("p", "m", &program(true), ("reached", &reached), &differs), Ok((true, 2)));
    let unreached = std::panic::catch_unwind(|| killed("p", "m", &program(false), ("reached", &reached), &differs));
    assert!(unreached.is_err(), "a baseline without the reach signal must fail the check, not judge the mutant");
    let unreached = std::panic::catch_unwind(|| spared("p", "m", &program(false), ("reached", &reached), &|c: &Out, m: &Out| c == m));
    assert!(unreached.is_err(), "spared must require the reach signal too");
}

#[test]
fn a_kill_predicate_that_holds_without_the_mutant_is_refused() {
    // "the value is not 2" also holds for the unchanged program: it cannot show a kill
    let vacuous = std::panic::catch_unwind(|| killed("p", "m", &program(true), ("reached", &reached), &|_: &Out, m: &Out| m.1 != 2));
    assert!(vacuous.is_err());
}

#[test]
fn a_survivor_and_a_changed_program_are_reported() {
    let unchanged = |_: Arm| (true, 1);
    assert!(killed("p", "m", &unchanged, ("reached", &reached), &differs).unwrap_err().contains("survived"));
    assert!(spared("p", "m", &program(true), ("reached", &reached), &|c: &Out, m: &Out| c == m).is_err());
    assert_eq!(spared("p", "m", &unchanged, ("reached", &reached), &|c: &Out, m: &Out| c == m), Ok((true, 1)));
}

/// The arm is what a runner applies: the baseline clears the variable, the judged run sets it.
#[test]
fn the_arm_sets_the_variable_only_for_the_judged_run() {
    let var = &spellings()[0];
    let seen = std::cell::RefCell::new(Vec::new());
    let record = |a: Arm| {
        let mut c = std::process::Command::new("true");
        a.apply(&mut c);
        let v = c.get_envs().find(|(k, _)| k.to_str() == Some(var.as_str())).map(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()));
        seen.borrow_mut().push(v);
        (true, seen.borrow().len() as u32)
    };
    assert!(killed("p", "nan", &record, ("reached", &reached), &differs).is_ok());
    assert_eq!(*seen.borrow(), vec![Some(None), Some(Some("nan".to_string()))]);
}
