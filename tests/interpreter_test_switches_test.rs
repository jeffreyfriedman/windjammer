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

//! `wj test --interpret` takes the interpreter switches of `wj run` (`--jit-inline-step`, `--for-mut-lower`,
//! `--jit-debug`; one `JitSwitches` type in `src/interpreter/runner.rs`, applied to every test's interpreter).
//! Each switch is judged by its counter on the `[fast]` line that `--jit-debug` prints on stderr (the `stepinline`
//! counter for the inline switch, `forwbdirect` for the loop lowering): it fires with the switch, stays 0 without
//! it, and the test run's stdout does not change. The mutant `switchplumb` (debug builds) drops the two behavior
//! switches on the test path and must bring both counters back to 0.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// A step loop calling a function without a result: `--jit-inline-step` inlines the call (`stepinline`).
const STEP: &str = "fn bump(edit v: Vec<int>, k: int) {\n    let mut i = 0\n    while i < v.len() {\n        v[i] += k\n        i += 1\n    }\n}\n\n@test\nfn test_step() {\n    let mut v: Vec<int> = Vec::new()\n    let (a, b): (int, int) = (1, 2)\n    v.push(a)\n    v.push(b)\n    let mut s: int = 0\n    while s < 400 {\n        bump(edit v, s)\n        s += 1\n    }\n    assert_eq(v[0], 79801)\n    assert_eq(v[1], 79802)\n}\n";

/// A writing loop over field paths: `--for-mut-lower` runs it as an index loop (`forwbdirect`).
const FORMUT: &str = "struct C {\n    x: f32,\n}\n\nfn bump(edit v: Vec<C>, k: f32) {\n    for p in mut v {\n        p.x += k * 2.0\n    }\n}\n\n@test\nfn test_formut() {\n    let mut v: Vec<C> = [C { x: 1.0 }, C { x: 2.0 }]\n    bump(edit v, 0.25)\n    assert_eq(v[0].x, 1.5)\n    assert_eq(v[1].x, 2.5)\n}\n";

#[derive(Debug)]
struct Run {
    out: String,
    err: String,
    code: Option<i32>,
}

/// `wj test --interpret ARGS... PATH` with the interpreter switches' environment cleared, then `env` and the mutant `arm` set.
fn wj_test(path: &Path, args: &[&str], env: &[(&str, &str)], arm: Arm) -> Run {
    let mut c = Command::new(WJ);
    for v in ["WJ_JIT", "WJ_JIT_LOOP_HOT", "WJ_JIT_DEBUG", "WJ_JIT_INLINE_STEP", "WJ_FOR_MUT_LOWER"] {
        c.env_remove(v);
    }
    arm.apply(&mut c);
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.args(["test", "--interpret"]).args(args).arg(path).stdin(std::process::Stdio::null()).output().unwrap();
    Run { out: String::from_utf8_lossy(&o.stdout).into(), err: String::from_utf8_lossy(&o.stderr).into(), code: o.status.code() }
}

/// A directory holding `src` as `m_test.wj`.
fn project(src: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("m_test.wj"), src).unwrap();
    d
}

/// Counter `name` of the run's `[fast]` line (stderr).
fn counter(err: &str, name: &str) -> u64 {
    let line = err.lines().find_map(|l| l.strip_prefix("[fast] ")).unwrap_or_else(|| panic!("no [fast] line in:\n{err}"));
    let mut words = line.split_whitespace();
    while let Some(w) = words.next() {
        if w == name {
            return words.next().and_then(|n| n.parse().ok()).expect("counter value");
        }
    }
    panic!("no {name} counter in `{line}`")
}

fn passed(r: &Run) -> bool {
    r.code == Some(0) && r.out.contains("1 passed; 0 failed")
}

#[test]
fn the_inline_switch_reaches_the_test_interpreter() {
    let d = project(STEP);
    let on = wj_test(d.path(), &["--jit-inline-step", "--jit-debug"], &[], Arm::NONE);
    assert!(passed(&on), "{}\n{}", on.out, on.err);
    assert!(counter(&on.err, "stepinline") > 0, "the step call was not inlined:\n{}", on.err);
    assert_eq!(counter(&on.err, "forwbdirect"), 0, "the other switch is off");
}

#[test]
fn the_for_mut_lower_switch_reaches_the_test_interpreter() {
    let d = project(FORMUT);
    let on = wj_test(d.path(), &["--for-mut-lower", "--jit-debug"], &[], Arm::NONE);
    assert!(passed(&on), "{}\n{}", on.out, on.err);
    assert!(counter(&on.err, "forwbdirect") > 0, "the writing loop was not lowered:\n{}", on.err);
    assert_eq!(counter(&on.err, "stepinline"), 0, "the other switch is off");
}

#[test]
fn the_inline_switch_is_off_and_the_lowering_on_by_default() {
    let d = project(STEP);
    let r = wj_test(d.path(), &["--jit-debug"], &[], Arm::NONE);
    assert!(passed(&r), "{}\n{}", r.out, r.err);
    assert_eq!(counter(&r.err, "stepinline"), 0, "{}", r.err);
    let d = project(FORMUT);
    let r = wj_test(d.path(), &["--jit-debug"], &[], Arm::NONE);
    assert!(passed(&r), "{}\n{}", r.out, r.err);
    assert_eq!(counter(&r.err, "stepinline"), 0, "{}", r.err);
    assert!(counter(&r.err, "forwbdirect") > 0, "the writing loop was not lowered by default:\n{}", r.err);
}

#[test]
fn the_environment_names_work_like_the_flags() {
    let d = project(STEP);
    let r = wj_test(d.path(), &[], &[("WJ_JIT_INLINE_STEP", "1"), ("WJ_JIT_DEBUG", "1")], Arm::NONE);
    assert!(counter(&r.err, "stepinline") > 0, "{}", r.err);
    let d = project(FORMUT);
    let r = wj_test(d.path(), &[], &[("WJ_FOR_MUT_LOWER", "1"), ("WJ_JIT_DEBUG", "1")], Arm::NONE);
    assert!(counter(&r.err, "forwbdirect") > 0, "{}", r.err);
    // a falsey value is off, as for `wj run`
    let r = wj_test(d.path(), &[], &[("WJ_FOR_MUT_LOWER", "0"), ("WJ_JIT_DEBUG", "1")], Arm::NONE);
    assert_eq!(counter(&r.err, "forwbdirect"), 0, "{}", r.err);
}

/// The switches change nothing a test run prints on stdout, and the counters need `--jit-debug`.
#[test]
fn stdout_is_the_same_with_the_switches_and_stderr_is_quiet_without_debug() {
    let both = format!(
        "{STEP}\n{}",
        FORMUT
            .replace("fn bump", "fn bump_c")
            .replace("bump(edit v, 0.25)", "bump_c(edit v, 0.25)")
    );
    let d = project(&both);
    let base = wj_test(d.path(), &[], &[], Arm::NONE);
    let all = wj_test(d.path(), &["--jit-inline-step", "--for-mut-lower"], &[], Arm::NONE);
    let dbg = wj_test(d.path(), &["--jit-inline-step", "--for-mut-lower", "--jit-debug"], &[], Arm::NONE);
    assert_eq!(base.out.matches(" ... ok").count(), 2, "{}\n{}", base.out, base.err);
    assert_eq!(base.out, all.out);
    assert_eq!(base.out, dbg.out);
    assert!(!all.err.contains("[fast]"), "counters printed without --jit-debug:\n{}", all.err);
    // the counters are the run's: both tests' loops are in the one line
    assert!(counter(&dbg.err, "stepinline") > 0 && counter(&dbg.err, "forwbdirect") > 0, "{}", dbg.err);
}

/// Every route to a test's interpreter applies them: a filter, a single file and a simulated run.
#[test]
fn filter_single_file_and_simulation_apply_the_switches() {
    let d = project(STEP);
    let file = d.path().join("m_test.wj");
    for (args, path) in [
        (vec!["--jit-inline-step", "--jit-debug", "--filter", "test_step"], d.path().to_path_buf()),
        (vec!["--jit-inline-step", "--jit-debug"], file.clone()),
        (vec!["--jit-inline-step", "--jit-debug", "--simulate", "--seed", "1"], d.path().to_path_buf()),
    ] {
        let r = wj_test(&path, &args, &[], Arm::NONE);
        assert!(counter(&r.err, "stepinline") > 0, "{args:?}:\n{}\n{}", r.out, r.err);
    }
}

/// The mutant `switchplumb` (debug builds) leaves the two behavior switches off on the test path: the counters of
/// a baseline that fires them go to 0.
#[cfg(debug_assertions)]
#[test]
fn a_test_path_that_drops_the_switches_is_caught() {
    for (name, src, flag, counter_name) in [("step", STEP, "--jit-inline-step", "stepinline"), ("formut", FORMUT, "--for-mut-lower", "forwbdirect")] {
        let d = project(src);
        let run = |a: Arm| wj_test(d.path(), &[flag, "--jit-debug"], &[], a);
        let fires = |r: &Run| passed(r) && counter(&r.err, counter_name) > 0;
        mutant::killed(name, "switchplumb", &run, (&format!("`{counter_name}` fires with {flag}"), &fires), &|_, m| passed(m) && counter(&m.err, counter_name) == 0)
            .unwrap_or_else(|e| panic!("{e}"));
    }
}

/// The paths that ignore the switches are listed in the promise for `wj test --jit-inline-step`, and the list stays
/// true: the switches are applied at exactly two places in the sources, `run_entry` (`wj run`) and `run_one_test`
/// (`wj test --interpret`), and the promise names every other interpreter route as ignoring them.
#[test]
fn the_paths_that_ignore_the_switches_are_listed_and_stay_the_only_others() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let promises = std::fs::read_to_string(root.join("docs/promises.toml")).unwrap();
    let at = promises.find("id = \"wj test --jit-inline-step\"").expect("promise entry");
    let entry = &promises[at..promises[at..].find("[[promise]]").map_or(promises.len(), |e| at + e)];
    for ignored in ["src/doctest/check.rs", "pair_run", "code_mode", "hot", "debugger", "repl"] {
        assert!(entry.contains(ignored), "the promise must list `{ignored}` as ignoring the switches:\n{entry}");
    }
    let mut sites = Vec::new();
    let mut stack = vec![root.join("src")];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&p).unwrap();
                let mut func = String::new();
                for line in text.lines() {
                    if let Some(i) = line.find("fn ") {
                        func = line[i + 3..].split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("").to_string();
                    }
                    if line.contains("switches.apply(") {
                        sites.push(format!("{}::{func}", p.file_name().unwrap().to_string_lossy()));
                    }
                }
            }
        }
    }
    sites.sort();
    assert_eq!(sites, ["runner.rs::run_entry", "runner.rs::run_one_test"], "a new place applies the switches: update the promise list");
}
