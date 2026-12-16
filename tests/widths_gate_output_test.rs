//! The widths gate must not touch this process's stdout or stderr (t-58dc69, root cause of t-fdab7c).
//!
//! The gate used to build a flagged program in-process with descriptors 1 and 2 pointed at the null device.
//! Descriptors belong to the whole process, so every other thread's output (a concurrent test's result line)
//! vanished while the gate ran. The build now runs in a child process.
//!
//! The test re-runs itself as a child with `--nocapture` so it owns its stdout: the inner run keeps a thread
//! printing numbered lines while `predicted_widths` builds a flagged program, then reports how many it printed;
//! the outer test counts the lines that actually reached the pipe.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const INNER: &str = "WJ_T58DC69_INNER";

#[test]
fn a_concurrent_threads_stdout_survives_the_widths_gate() {
    if std::env::var_os(INNER).is_some() {
        inner();
        return;
    }
    // the harness names a test by its full path (`all` nests this file in a module), which `--exact` needs
    let full = std::thread::current().name().expect("the harness names its test threads").to_string();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([full.as_str(), "--exact", "--nocapture", "--test-threads=1"])
        .env(INNER, "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    // (the harness's own "test <name> ... " prefix can share the first line)
    let seen = text.lines().filter(|l| l.contains("survivor-line ")).count();
    let said: usize = text
        .lines()
        .find_map(|l| l.strip_prefix("survivor-total ").and_then(|n| n.trim().parse().ok()))
        .unwrap_or_else(|| panic!("inner run reported no total (status {:?}):\n{text}\n{}", out.status, String::from_utf8_lossy(&out.stderr)));
    assert!(text.lines().any(|l| l == "survivor-predicted yes"), "the gate made no prediction, so no build ran:\n{text}");
    assert!(said >= 20, "the inner thread printed too little ({said}) to overlap the build");
    assert_eq!(seen, said, "stdout lines printed during the gate were lost: {seen} of {said} reached the pipe");
}

fn inner() {
    let repro = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/drift_corpus/repros/let_literal_captured_by_closure.wj");
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let printer = std::thread::spawn(move || {
        let mut n = 0usize;
        while !flag.load(Ordering::SeqCst) {
            println!("survivor-line {n}");
            let _ = std::io::stdout().flush();
            eprintln!("survivor-err {n}");
            n += 1;
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        n
    });
    let found = windjammer::cli::widths_gate::predicted_widths_with(&repro, Some(std::path::Path::new(env!("CARGO_BIN_EXE_wj"))));
    stop.store(true, Ordering::SeqCst);
    let n = printer.join().unwrap();
    println!("survivor-predicted {}", if found.is_empty() { "no" } else { "yes" });
    println!("survivor-total {n}");
}
