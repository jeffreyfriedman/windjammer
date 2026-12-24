//! `capped::capped` hands a spawned command its share of the cores (tests/common/capped.rs).

#[path = "common/capped.rs"]
mod capped;
#[path = "common/scratch.rs"]
mod scratch;

use std::process::Command;

#[test]
fn the_share_is_cores_over_test_threads_and_at_least_one() {
    assert_eq!(capped::share_of(2, 8), 4);
    assert_eq!(capped::share_of(16, 8), 1);
    assert_eq!(capped::share_of(2, 1), 1);
}

#[test]
fn the_cap_environment_follows_the_rules() {
    let env = |t, c, r, cores| capped::cap_env(t, c, r, cores);
    let get = |v: &[(&'static str, String)], k: &str| v.iter().find(|(n, _)| *n == k).map(|(_, s)| s.clone());
    let v = env(Some("2"), None, None, 8);
    assert_eq!(get(&v, "CARGO_BUILD_JOBS").as_deref(), Some("4"));
    assert_eq!(get(&v, "RAYON_NUM_THREADS").as_deref(), Some("4"));
    assert_eq!(get(&v, "WJ_PARENT_JOBS").as_deref(), Some("2"));
    // an explicit value is forwarded, not replaced
    let v = env(Some("2"), Some("3"), Some("5"), 8);
    assert_eq!(get(&v, "CARGO_BUILD_JOBS").as_deref(), Some("3"));
    assert_eq!(get(&v, "RAYON_NUM_THREADS").as_deref(), Some("5"));
    // junk or empty values are not explicit
    let v = env(Some("2"), Some(""), Some("x"), 8);
    assert_eq!(get(&v, "CARGO_BUILD_JOBS").as_deref(), Some("4"));
    // no test-thread cap: nothing is invented
    assert!(env(None, None, None, 8).is_empty());
    assert!(env(Some("0"), None, None, 8).is_empty());
}

/// Body of the child run: `RUST_TEST_THREADS=2` and no explicit caps, a command cleared of every variable.
#[test]
#[ignore = "run in a child process by the_helper_caps_a_command_after_env_clear"]
fn child_prints_the_caps_of_a_cleared_command() {
    if !scratch::in_test_child() {
        return;
    }
    let mut c = Command::new("sh");
    c.args(["-c", "echo $CARGO_BUILD_JOBS $RAYON_NUM_THREADS $WJ_PARENT_JOBS"]).env_clear();
    let out = capped::capped(&mut c).output().expect("run sh");
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let share = (cores / 2).max(1);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), format!("{share} {share} 2"));
}

#[test]
fn the_helper_caps_a_command_after_env_clear() {
    scratch::run_ignored_test_in_child(
        module_path!(),
        "child_prints_the_caps_of_a_cleared_command",
        &[
            ("RUST_TEST_THREADS", "2".as_ref()),
            // the harness's own exports must not look like an explicit choice in the child
            ("CARGO_BUILD_JOBS", "".as_ref()),
            ("RAYON_NUM_THREADS", "".as_ref()),
        ],
    );
}
