//! Gates: `wj test --jobs N` / `WJ_TEST_JOBS` cap how many tests run at once, and a capped or nested `wj`
//! sizes its rayon pool to its share of the cores (`wj doctor --json` reports `rayon_threads`).

#[path = "common/plain_paths.rs"]
mod plain_paths;

use std::process::{Command, Output};

fn wj() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_wj"));
    for k in ["RAYON_NUM_THREADS", "WJ_TEST_JOBS", "WJ_PARENT_JOBS", "WJ_AGENT"] {
        c.env_remove(k);
    }
    c
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

fn rayon_threads(c: &mut Command) -> u64 {
    let o: Output = c.args(["doctor", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stdout)));
    v["rayon_threads"].as_u64().expect("doctor --json reports rayon_threads")
}

fn share(n: usize) -> u64 {
    (cores() / n).max(1) as u64
}

#[test]
fn default_pool_uses_every_core() {
    assert_eq!(rayon_threads(&mut wj()), cores() as u64);
}

#[test]
fn test_jobs_env_caps_the_pool() {
    assert_eq!(rayon_threads(wj().env("WJ_TEST_JOBS", "4")), share(4));
    assert_eq!(rayon_threads(wj().env("WJ_TEST_JOBS", "1")), share(1));
}

#[test]
fn child_of_a_capped_wj_gets_its_share() {
    assert_eq!(rayon_threads(wj().env("WJ_PARENT_JOBS", "2")), share(2));
    assert_eq!(rayon_threads(wj().env("WJ_PARENT_JOBS", "1000")), 1);
}

#[test]
fn explicit_rayon_num_threads_always_wins() {
    let o = rayon_threads(wj().env("RAYON_NUM_THREADS", "3").env("WJ_TEST_JOBS", "4").env("WJ_PARENT_JOBS", "2"));
    assert_eq!(o, 3);
}

/// Each test claims a lock file and fails if another test holds it: two tests running at once are caught.
fn lock_fixture(dir: &std::path::Path, tests: usize) {
    let lock = dir.join("lock");
    let mut src = String::from("use std::fs\n\n");
    for i in 0..tests {
        src.push_str(&format!(
            "@test\nfn test_t{i}() {{\n    assert(!fs::exists(\"{l}\"))\n    fs::write(\"{l}\", \"x\").unwrap_or(())\n    fs::remove_file(\"{l}\").unwrap_or(())\n}}\n\n",
            l = plain_paths::path_to_wj_string_literal(&lock)
        ));
    }
    std::fs::write(dir.join("lock_test.wj"), src).unwrap();
}

#[test]
fn jobs_1_never_overlaps_interpreted_tests() {
    let d = tempfile::tempdir().unwrap();
    lock_fixture(d.path(), 6);
    let o = wj().args(["test", "--interpret", "--jobs", "1"]).arg(d.path()).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{text}");
    assert!(text.contains("6 passed; 0 failed"), "{text}");
}

#[test]
fn jobs_flag_beats_env_and_rejects_zero() {
    let d = tempfile::tempdir().unwrap();
    lock_fixture(d.path(), 1);
    let o = wj().env("WJ_TEST_JOBS", "3").args(["test", "--interpret", "-j", "2"]).arg(d.path()).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let bad = wj().args(["test", "--interpret", "--jobs", "0"]).arg(d.path()).output().unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("job count"));
}
