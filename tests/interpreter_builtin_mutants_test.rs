//! Mutation checks for the interpreter's shared builtin classes (drift gate, step `builtin-mutants`).
//!
//! The walker and the resolved engine share the integer, float, string, format, sequence, map, option, iterator and
//! JSON builtins, so a break in one of them moves both engines together and the walker-vs-resolved comparison cannot
//! see it; only the compiled output can. Each program of `tests/drift_corpus/mutants/<class>.wj` therefore carries
//! the output the compiled program prints (`<class>.expected`, worked out from Rust's semantics). In debug builds
//! `WJ_JIT_MUTANT=<class>` deliberately breaks that class (`Interpreter::mutant`), and the check shows the program's
//! output then differs from the expected one under both engines, then that the restored builtin prints it again.
//! A class with a program but no mutant (or a mutant that changes nothing) fails here.
//!
//! A mutated run must also END NORMALLY (exit code 0): not by a signal (SIGILL, SIGSEGV, SIGABRT), not through a
//! Rust panic, and not through a clean runtime error (any non-zero exit). A crash prints nothing, which "the output differs" alone would count as a kill. A class whose mutant
//! deliberately corrupts machine code would be declared in `EXPECTED_CRASH` with the exact signal it must die of;
//! every builtin class here is semantic-only (it changes a builtin's result, never emitted code), so the list is empty.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const CLASSES: &[&str] = &["int", "float", "format", "string", "seq", "map", "option", "iter", "json"];

/// The signal that ended the process, if any.
#[cfg(unix)]
fn signal(s: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    s.signal()
}
// On Windows a crash shows up as a non-zero exit code (e.g. STATUS_ILLEGAL_INSTRUCTION), so it fails the exit-0 rule
// and a declared EXPECTED_CRASH class cannot pass there.
#[cfg(not(unix))]
fn signal(_: &std::process::ExitStatus) -> Option<i32> {
    None
}

/// Classes whose mutant is declared to kill the process: `(class, signal number, why)`. Spell the number with the
/// `libc::SIG*` constant, never a raw value (SIGBUS is 7 on Linux, 10 on macOS). Empty: no builtin mutant produces
/// invalid code, so a signal from any of them is a bug and fails `every_builtin_class_check_is_load_bearing`.
#[cfg(debug_assertions)]
const EXPECTED_CRASH: &[(&str, i32, &str)] = &[];

fn run(class: &str, engine: &str, arm: Arm) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/drift_corpus/mutants/{class}.wj"));
    let mut c = Command::new(WJ);
    c.args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(&p).stdin(std::process::Stdio::null());
    arm.apply(c.env_remove("WJ_JIT"));
    let o = c.output().unwrap();
    match signal(&o.status) {
        Some(sig) => format!("signal {sig}\n{}", String::from_utf8_lossy(&o.stdout)),
        None => format!("exit {:?}\n{}", o.status.code(), String::from_utf8_lossy(&o.stdout)),
    }
}

fn expected(class: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/drift_corpus/mutants/{class}.expected"));
    format!("exit Some(0)\n{}", std::fs::read_to_string(p).unwrap())
}

#[test]
fn every_builtin_class_program_has_a_check() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/drift_corpus/mutants");
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.unwrap().path().file_stem().map(|s| s.to_string_lossy().to_string()))
        .collect();
    found.sort();
    found.dedup();
    let mut want: Vec<String> = CLASSES.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(found, want, "tests/drift_corpus/mutants and CLASSES list different classes");
}

#[test]
fn restored_builtins_print_the_compiled_output() {
    for class in CLASSES {
        for engine in ["walker", "resolved"] {
            assert_eq!(run(class, engine, Arm::NONE), expected(class), "{class} under {engine} differs from the compiled output");
        }
    }
}

/// Debug builds only: release builds ignore the mutant. Each program is judged only once it prints the compiled
/// output without a mutant (`mutant::killed`).
#[test]
#[cfg(debug_assertions)]
fn every_builtin_class_check_is_load_bearing() {
    for class in CLASSES {
        let want = expected(class);
        let prints = |o: &String| *o == want;
        for engine in ["walker", "resolved"] {
            let program = format!("{class}.wj under {engine}");
            let runner = |a: Arm| run(class, engine, a);
            let mutated = mutant::killed(&program, class, &runner, ("the compiled output", &prints), &|_, m| *m != want).unwrap_or_else(|e| panic!("{e}"));
            // the mutated run ends normally, or dies of exactly the signal its class declares
            match EXPECTED_CRASH.iter().find(|(c, _, _)| c == class) {
                None => assert!(mutated.starts_with("exit Some(0)\n"), "{program}: the mutated run did not exit with code 0 (crash or error), not a declared crash class:\n{mutated}"),
                Some((_, sig, why)) => assert!(mutated.starts_with(&format!("signal {sig}\n")), "{program}: declared to die of signal {sig} ({why}), got:\n{mutated}"),
            }
            // the other classes' mutants leave this program alone
            let other = CLASSES.iter().find(|c| *c != class).unwrap();
            mutant::spared(&program, other, &runner, ("the compiled output", &prints), &|c, m| c == m).unwrap_or_else(|e| panic!("{e}"));
        }
    }
}
