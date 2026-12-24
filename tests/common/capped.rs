//! Parallelism caps for the processes a test spawns.
//!
//! `RUST_TEST_THREADS=N` bounds how many tests run at once, but every test that starts `cargo`, `rustc` or `wj`
//! hands that child all the cores, so a run capped at 2 threads still loads the machine. [`capped`] gives a
//! command its share (`cores / N`, at least 1) as `CARGO_BUILD_JOBS`, `RAYON_NUM_THREADS` and `WJ_PARENT_JOBS`. It
//! sets them on the command itself, so it works after `env_clear()` too. An explicit `CARGO_BUILD_JOBS` or
//! `RAYON_NUM_THREADS` in the test process is forwarded instead of the computed share. With `RUST_TEST_THREADS`
//! unset nothing is added, apart from forwarding such explicit values.
//!
//! Include with `#[path = "common/capped.rs"] mod capped;` (adjust the prefix for nested suites). Raw
//! `Command::new("cargo")` / `Command::new("rustc")` / `env!("CARGO")` spawns in tests are held to a shrinking
//! ceiling by `tests/raw_spawn_ratchet_test.rs`.
#![allow(dead_code)]

use std::process::Command;

/// A whole number of at least 1 (anything else is "not set").
fn count(v: Option<&str>) -> Option<usize> {
    v.and_then(|s| s.trim().parse::<usize>().ok()).filter(|n| *n >= 1)
}

/// The share of `cores` for each of `threads` tests running at once.
pub fn share_of(threads: usize, cores: usize) -> usize {
    (cores / threads.max(1)).max(1)
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// The environment a capped child gets, from the values the test process sees. Pure, so it can be checked directly.
pub fn cap_env(rust_test_threads: Option<&str>, cargo_jobs: Option<&str>, rayon_threads: Option<&str>, cores: usize) -> Vec<(&'static str, String)> {
    let threads = count(rust_test_threads);
    let share = threads.map(|n| share_of(n, cores));
    let mut out = Vec::new();
    if let Some(v) = count(cargo_jobs).or(share) {
        out.push(("CARGO_BUILD_JOBS", v.to_string()));
    }
    if let Some(v) = count(rayon_threads).or(share) {
        out.push(("RAYON_NUM_THREADS", v.to_string()));
    }
    if let Some(n) = threads {
        out.push(("WJ_PARENT_JOBS", n.to_string()));
    }
    out
}

/// The environment [`capped`] applies in this process.
pub fn current_cap_env() -> Vec<(&'static str, String)> {
    let get = |k: &str| std::env::var(k).ok();
    cap_env(get("RUST_TEST_THREADS").as_deref(), get("CARGO_BUILD_JOBS").as_deref(), get("RAYON_NUM_THREADS").as_deref(), cores())
}

/// Give `cmd` its share of the machine. Apply it after `env_clear()`, whatever else the command sets.
pub fn capped(cmd: &mut Command) -> &mut Command {
    for (k, v) in current_cap_env() {
        cmd.env(k, v);
    }
    cmd
}

/// Process-wide backstop: with `RUST_TEST_THREADS` set, export `CARGO_BUILD_JOBS` and `RAYON_NUM_THREADS` unless
/// they already hold a valid count, so a spawn that does not go through [`capped`] still inherits the share.
/// Called once before `main` by the consolidated test binary (`tests/all.rs`).
pub fn export_process_caps() {
    let get = |k: &str| std::env::var(k).ok();
    if count(get("RUST_TEST_THREADS").as_deref()).is_none() {
        return;
    }
    for (k, v) in current_cap_env() {
        if k != "WJ_PARENT_JOBS" && count(get(k).as_deref()).is_none() {
            std::env::set_var(k, v);
        }
    }
}
