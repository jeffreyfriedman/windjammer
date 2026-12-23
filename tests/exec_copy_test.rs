//! Gate for tests/common/exec_copy.rs: a copied executable runs at once even while other threads spawn processes, and
//! the tests that run a copy of a binary all go through that helper.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[path = "common/exec_copy.rs"]
mod exec_copy;
#[path = "common/rel_key.rs"]
mod rel_key;
use rel_key::rel_key;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// Sibling threads fork continuously (as the multi-threaded test binary does) while the copy is written and executed.
/// With `fs::copy` this fails on Linux with ETXTBSY within a few rounds; the helper must never fail.
#[test]
fn a_copy_runs_while_other_threads_spawn_processes() {
    let stop = Arc::new(AtomicBool::new(false));
    let spawners: Vec<_> = (0..4)
        .map(|_| {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = Command::new(WJ).arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
                }
            })
        })
        .collect();
    let d = tempfile::tempdir().unwrap();
    let mut failure = None;
    for i in 0..40 {
        let copy = d.path().join(format!("wj-copy-{i}"));
        exec_copy::copy_executable(Path::new(WJ), &copy);
        let ran = Command::new(&copy).arg("--version").stdin(Stdio::null()).output();
        // Delete each copy right after use: 40 copies of wj would keep over a GB on disk.
        let _ = std::fs::remove_file(&copy);
        match ran {
            Ok(o) if o.status.success() => {}
            Ok(o) => failure = Some(format!("round {i}: exit {:?}", o.status)),
            Err(e) => failure = Some(format!("round {i}: {e}")),
        }
        if failure.is_some() {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    for s in spawners {
        s.join().unwrap();
    }
    assert!(failure.is_none(), "running a fresh copy failed: {}", failure.unwrap());
}

/// No test copies a binary with `fs::copy` and then runs it: the copy goes through `exec_copy::copy_executable`.
#[test]
fn tests_copy_binaries_through_the_helper() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut offenders = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "rs") || p.ends_with("exec_copy.rs") || p.ends_with("exec_copy_test.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            for (n, line) in text.lines().enumerate() {
                let copies = line.contains("fs::copy(");
                let binary = ["(WJ,", "CARGO_BIN_EXE", "bin_src", "\"release\""].iter().any(|k| line.contains(k));
                if copies && binary {
                    offenders.push(format!("{}:{}: {}", rel_key(p.strip_prefix(&root).unwrap()), n + 1, line.trim()));
                }
            }
        }
    }
    assert!(offenders.is_empty(), "copy executables with exec_copy::copy_executable (ETXTBSY):\n{}", offenders.join("\n"));
}
