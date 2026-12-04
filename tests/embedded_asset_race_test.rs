//! The embedded std/runtime trees are materialized into one shared cache dir per content hash.
//! Many `wj` processes (and many threads of one process, such as the interpreter tests) do this at
//! the same moment on a cold cache. Every caller must get back a COMPLETE tree that stays complete:
//! no writer may delete or half-write a directory another caller was handed.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::Path;
use std::sync::{Arc, Barrier};
use windjammer::embedded_assets::{file_count, materialize_in, Asset};

fn files_under(dir: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|f| f != ".complete") {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn concurrent_cold_materialize_hands_every_caller_a_complete_tree() {
    const THREADS: usize = 16;
    const ROUNDS: usize = 12;
    let want = file_count(Asset::StdWj);
    let mut bad = Vec::new();
    for round in 0..ROUNDS {
        let root = Scratch::new(&format!("embed-race-{round}"));
        let root_path = Arc::new(root.path().to_path_buf());
        let gate = Arc::new(Barrier::new(THREADS));
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let (root_path, gate) = (root_path.clone(), gate.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    let dir = materialize_in(Asset::StdWj, &root_path).expect("materialize");
                    let seen = files_under(&dir);
                    (dir, seen)
                })
            })
            .collect();
        let got: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for (dir, seen) in &got {
            let after = files_under(dir);
            if *seen != want || after != want {
                bad.push(format!("round {round}: {} had {seen} files when handed back, {after} after all writers finished; want {want}", dir.display()));
            }
        }
    }
    assert!(bad.is_empty(), "a caller was handed an incomplete embedded tree:\n{}", bad.join("\n"));
}
