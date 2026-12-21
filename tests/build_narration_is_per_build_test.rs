#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
))]

//! An in-process build is quiet for itself only (`src/narration.rs`).
//!
//! `wj check` and `wj run --interpret` generate the program in-process the way `wj build` does; the build's narration
//! must not reach the program's output. That used to be done by pointing descriptors 1 and 2 at the null device for
//! the length of the build, which silenced every thread of the process: in `cargo test --test all`, another test's
//! `test ... ok` line written during the build was lost, so the run's counts were short.
//!
//! - Dynamic: lines another thread writes to stdout while in-process builds run all arrive, and the builds' own
//!   narration does not (a child copy of this test binary runs the scenario, so its stdout can be read).
//! - Class gate: outside the program's own output (the interpreter) and the entry points, no source prints with the
//!   `print!` family directly, and every parallel section carries the caller's narration state into its workers.

#[path = "common/arch_scan.rs"]
mod arch_scan;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Set in the child: the program to build while the writer writes.
const INNER: &str = "WJ_NARRATION_INNER_PROGRAM";
/// Set in the child: the program to build once, loudly (the positive control: its narration must show).
const LOUD: &str = "WJ_NARRATION_LOUD_PROGRAM";
/// What the narrating program's build says (any one of them shows that it narrated).
const NARRATION_MARKS: [&str; 3] = ["W0007", "W0008", "deprecated"];
const LINES: usize = 300;
/// A program whose build narrates (deprecation warnings from the parser stage).
const NARRATING: &str = "tests/conformance_programs/62_vec_alias_semantics.wj";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn write_stdout(text: &str) {
    #[cfg(unix)]
    {
        // SAFETY: a plain write of a live buffer to descriptor 1
        let _ = unsafe { libc::write(1, text.as_ptr().cast(), text.len()) };
    }
    #[cfg(not(unix))]
    {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }
}

/// The scenario, run only in the child: in-process builds in a loop on one thread while this one writes numbered
/// lines straight to descriptor 1, until both at least three builds and all lines are done.
#[test]
fn inner_lines_written_beside_in_process_builds() {
    let Ok(program) = std::env::var(INNER) else {
        return;
    };
    // libtest's `test NAME ... ` has no newline yet: end it, so every numbered line stands alone
    write_stdout("\n");
    let (stop, builds) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let builder = {
        let (stop, builds) = (stop.clone(), builds.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let scratch = tempfile::tempdir().unwrap();
                let built = windjammer::cli::widths_gate::built_in_process(
                    Path::new(&program),
                    scratch.path(),
                );
                assert!(
                    built.is_some_and(|files| !files.is_empty()),
                    "the in-process build generated nothing"
                );
                builds.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    let mut n = 0;
    while n < LINES || builds.load(Ordering::SeqCst) < 3 {
        write_stdout(&format!("concurrent line {n}\n"));
        n += 1;
        std::thread::sleep(Duration::from_millis(1));
    }
    stop.store(true, Ordering::SeqCst);
    builder.join().expect("builder thread");
    write_stdout(&format!("concurrent lines written: {n}\n"));
}

/// The positive control, run only in the child: the same program built once outside `quietly`, so its narration
/// reaches this process's output.
#[test]
fn inner_loud_build_of_the_narrating_program() {
    let Ok(program) = std::env::var(LOUD) else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    windjammer::build_project(
        Path::new(&program),
        scratch.path(),
        windjammer::CompilationTarget::Rust,
        false,
    )
    .expect("the loud build of the narrating program");
}

/// The narration the child's build printed (stdout and stderr), with the inner test `name` given `var = program`.
fn child_run(name: &str, var: &str) -> (std::process::Output, String, String) {
    let exe = std::env::current_exe().unwrap();
    let o = Command::new(exe)
        .args([
            "--exact",
            &format!("build_narration_is_per_build_test::{name}"),
        ])
        .args(["--nocapture", "--test-threads=1"])
        .env(var, root().join(NARRATING))
        .output()
        .unwrap();
    let (out, err) = (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    );
    (o, out, err)
}

#[test]
fn lines_another_thread_writes_during_an_in_process_build_all_arrive() {
    // Positive control: built loudly, the program narrates, so the absence checked below means something.
    let (loud, loud_out, loud_err) = child_run("inner_loud_build_of_the_narrating_program", LOUD);
    assert!(
        loud.status.success(),
        "the loud build failed\nstdout:\n{loud_out}\nstderr:\n{loud_err}"
    );
    assert!(
        NARRATION_MARKS.iter().any(|m| loud_out.contains(m) || loud_err.contains(m)),
        "{NARRATING} no longer narrates any of {NARRATION_MARKS:?} when built loudly; pick a program that does\n\
         stdout:\n{loud_out}\nstderr:\n{loud_err}"
    );
    let (o, out, err) = child_run("inner_lines_written_beside_in_process_builds", INNER);
    assert!(
        o.status.success(),
        "the scenario failed\nstdout:\n{out}\nstderr:\n{err}"
    );
    let written: usize = out
        .lines()
        .find_map(|l| l.strip_prefix("concurrent lines written: "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| {
            panic!("the scenario's closing line is missing\nstdout:\n{out}\nstderr:\n{err}")
        });
    let missing: Vec<usize> = (0..written)
        .filter(|n| !out.lines().any(|l| l == format!("concurrent line {n}")))
        .collect();
    assert!(
        missing.is_empty(),
        "{} of {written} lines written to stdout while in-process builds ran never arrived (first: {:?})",
        missing.len(),
        &missing[..missing.len().min(10)]
    );
    for said in NARRATION_MARKS {
        assert!(
            !out.contains(said) && !err.contains(said),
            "the in-process build narrated `{said}`:\nstdout:\n{out}\nstderr:\n{err}"
        );
    }
}

/// Front ends whose prints are the command's or the program's own output, and the macros themselves.
/// The three `src/toolchain/` files print the toolchain warnings `src/bin/wj_cli_cmds.rs` (`run_toolchain`) asks for
/// before a command runs (pin mismatch, stale binary, binary behind its checkout); no build calls them.
const DIRECT_PRINT_ALLOWED: &[&str] = &[
    "src/interpreter/",
    "src/bin/",
    "src/test_runner/",
    "src/toolchain/behind.rs",
    "src/toolchain/pin.rs",
    "src/toolchain/stale.rs",
    "src/main.rs",
    "src/narration.rs",
];

/// Threads handed work without the narration state, by file, with how many such hand-offs the file may hold: none
/// runs pipeline code, so none can narrate inside a quiet build. A new hand-off in one of these files, or anywhere
/// else, fails the gate until it carries the state (`narration::current()` and `.within`) or is listed with a reason.
const UNCARRIED_THREADS_ALLOWED: &[(&str, usize, &str)] = &[
    (
        "src/cli/verify.rs",
        2,
        "reads the command's stdin and feeds a child's stdin",
    ),
    ("src/cli/stdin_text.rs", 3, "feed a child's stdin"),
    (
        "src/check/scope.rs",
        1,
        "feeds `git check-ignore` its paths",
    ),
    ("src/package/graph.rs", 1, "feeds git's stdin"),
    ("src/reduce/proc.rs", 2, "drain a child's stdout and stderr"),
    (
        "src/reduce/engine.rs",
        1,
        "`wj reduce` runs candidate predicates in parallel, never inside a build",
    ),
    (
        "src/doctest/check.rs",
        1,
        "the `wj doctest` checker's big-stack thread, never inside a build",
    ),
];

fn gated(rel: &str) -> bool {
    !DIRECT_PRINT_ALLOWED
        .iter()
        .any(|a| rel == *a || (a.ends_with('/') && rel.starts_with(a)))
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `(line, macro)` of every direct `print!`, `println!`, `eprint!` or `eprintln!` in `code` (comments and literals
/// blanked by `arch_scan::strip_code`); `std::println!` counts, `crate::nprintln!` does not.
fn direct_prints(code: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (i, line) in code.lines().enumerate() {
        for name in ["eprintln", "eprint", "println", "print"] {
            let mut from = 0;
            while let Some(at) = line[from..].find(name).map(|p| p + from) {
                let end = at + name.len();
                let before = line[..at].chars().next_back();
                let after = line[end..].chars().next();
                if after == Some('!')
                    && !before.is_some_and(is_ident)
                    && !line[end + 1..].starts_with('=')
                {
                    out.push((i + 1, name.to_string()));
                }
                from = end;
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Openers of work on other threads: rayon's parallel sections, and std's threads.
const PARALLEL_OPENERS: [&str; 6] = [
    ".into_par_iter()",
    ".par_iter()",
    ".par_iter_mut()",
    ".par_bridge()",
    "rayon::join(",
    "rayon::scope(",
];
const THREAD_OPENERS: [&str; 3] = ["thread::spawn(", "thread::scope(", "thread::Builder::new("];

/// Lines (1-based) that open a parallel section with neither `narration::carried(` nor `.within(` among the lines
/// after it: its workers would run with their own narration state, not the caller's.
fn uncarried_parallel(code: &str) -> Vec<usize> {
    uncarried(code, &PARALLEL_OPENERS)
}

/// As `uncarried_parallel`, for `std::thread::spawn`, `std::thread::scope` and `std::thread::Builder`.
fn uncarried_threads(code: &str) -> Vec<usize> {
    uncarried(code, &THREAD_OPENERS)
}

fn uncarried(code: &str, openers: &[&str]) -> Vec<usize> {
    let lines: Vec<&str> = code.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if openers.iter().any(|o| line.contains(o))
            && !lines[i..(i + 4).min(lines.len())]
                .iter()
                .any(|l| l.contains("narration::carried(") || l.contains(".within("))
        {
            out.push(i + 1);
        }
    }
    out
}

#[test]
fn outside_the_front_ends_nothing_prints_directly_and_parallel_work_carries_narration() {
    let files = arch_scan::load_src_files(&root());
    assert!(
        files.iter().any(|f| f.rel == "src/narration.rs"),
        "src/narration.rs is missing"
    );
    let mut problems = Vec::new();
    for f in files.iter().filter(|f| gated(&f.rel)) {
        for (line, name) in direct_prints(&f.code) {
            problems.push(format!(
                "{}:{line}: `{name}!` (use `crate::n{name}!`)",
                f.rel
            ));
        }
        for line in uncarried_parallel(&f.code) {
            problems.push(format!(
                "{}:{line}: parallel section without `narration.within` in its workers",
                f.rel
            ));
        }
        let threads = uncarried_threads(&f.code);
        let allowed = UNCARRIED_THREADS_ALLOWED
            .iter()
            .find(|(file, ..)| *file == f.rel)
            .map_or(0, |(_, n, _)| *n);
        if threads.len() > allowed {
            problems.push(format!(
                "{}: {} thread hand-offs without the narration state (lines {threads:?}; {allowed} allowed): carry it \
                 with `narration::current()` and `.within`, or list the file with a reason",
                f.rel,
                threads.len()
            ));
        }
    }
    for (file, n, _) in UNCARRIED_THREADS_ALLOWED {
        let found = files
            .iter()
            .find(|f| f.rel == *file)
            .map_or(0, |f| uncarried_threads(&f.code).len());
        if found < *n {
            problems.push(format!("{file}: {n} uncarried thread hand-offs allowed, {found} found: lower the allowance"));
        }
    }
    assert!(
        problems.is_empty(),
        "the build pipeline must narrate through `crate::narration` (quiet per build, never by touching the \
         process's descriptors):\n{}",
        problems.join("\n")
    );
}

#[test]
fn the_print_scan_finds_direct_prints_and_leaves_the_narration_macros_alone() {
    let planted = arch_scan::strip_code(
        "println!(\"a\");\nlet _ = || eprintln!(\"b\");\nstd::print!(\"c\");\nx => eprint!(\"d\"),\ncrate::nprintln!(\"e\");\ncrate::neprint!(\"f\");\n// println!(\"g\")\nlet s = \"println!(h)\";\nlet print = 1; let y = print != 2;\n",
    );
    let found: Vec<String> = direct_prints(&planted)
        .into_iter()
        .map(|(l, n)| format!("{l}:{n}"))
        .collect();
    assert_eq!(found, ["1:println", "2:eprintln", "3:print", "4:eprint"]);
}

#[test]
fn the_parallel_scan_finds_a_section_without_the_carried_state() {
    let bare =
        "let v: Vec<_> = (0..n)\n    .into_par_iter()\n    .map(|i| work(i))\n    .collect();\n";
    let carried = "let v: Vec<_> = (0..n)\n    .into_par_iter()\n    .map(|i| {\n        narration.within(|| work(i))\n    })\n    .collect();\n";
    let mapped = "let v: Vec<_> = (0..n)\n    .into_par_iter()\n    .map(crate::narration::carried(|i: usize| work(i)))\n    .collect();\n";
    assert_eq!(uncarried_parallel(bare), [2]);
    assert!(uncarried_parallel(carried).is_empty());
    assert!(uncarried_parallel(mapped).is_empty());
}

#[test]
fn the_thread_scan_finds_spawn_scope_and_builder_without_the_carried_state() {
    let bare = "let h = std::thread::spawn(move || work());
thread::scope(|s| {
    s.spawn(|| work());
});



let b = std::thread::Builder::new()
    .spawn(move || work());
";
    let carried = "let n = crate::narration::current();
let h = std::thread::spawn(move || n.within(|| work()));
";
    assert_eq!(uncarried_threads(bare), [1, 2, 8]);
    assert!(uncarried_threads(carried).is_empty());
    assert!(
        uncarried_parallel(bare).is_empty(),
        "rayon's scan is separate"
    );
}

/// A build that panics inside `quietly` neither unwinds nor vanishes: the prediction falls back to the child-process
/// generator (in this test binary the "child" is the same pipeline run in-process, still quiet), the thread is loud
/// again, and the panic's message is handed back to be reported rather than swallowed.
#[test]
fn a_panicking_in_process_build_falls_back_and_keeps_its_message() {
    use windjammer::cli::widths_gate::{
        built_in_process_by, caught_quietly, predicted_widths_with, Source,
    };
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("widths.wj");
    // A u64 counter compared with `len()` (usize) and returned as `int`: the width trigger flags it.
    std::fs::write(
        &program,
        "pub fn count_items(items: Vec<int>) -> int {\n    let mut pi = 0_u64\n    while pi < items.len() {\n        pi = pi + 1_u64\n    }\n    pi as int\n}\n",
    )
    .unwrap();
    let panicked = std::sync::atomic::AtomicBool::new(false);
    let (found, how) = predicted_widths_with(&program, false, |path, scratch| {
        built_in_process_by(path, scratch, |_, _| {
            panicked.store(true, Ordering::SeqCst);
            panic!("injected build panic");
        })
    });
    assert!(
        panicked.load(Ordering::SeqCst),
        "the injected build never ran: the program was not flagged"
    );
    assert_eq!(
        how,
        Some(Source::ChildProcess),
        "a panicking in-process build must fall back to the child process"
    );
    assert!(
        !found.is_empty(),
        "the fallback generator found no width clash in a flagged program"
    );
    assert!(
        !windjammer::narration::is_quiet(),
        "the panic left the thread quiet"
    );
    let caught: Result<Option<()>, String> = caught_quietly(|| panic!("injected build panic"));
    assert_eq!(caught, Err("injected build panic".to_string()));
    assert!(
        !windjammer::narration::is_quiet(),
        "the panic left the thread quiet"
    );
}
