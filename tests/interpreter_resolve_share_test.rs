//! Every test of a `wj test --interpret` run loads the same project in a fresh interpreter. The whole-program
//! name resolution is the same for each, so one run resolves once and the other tests reuse it
//! (`parse_share.rs`, counted on the `[fast] resolveshare` line of `WJ_JIT_DEBUG`); what a test changes at run time
//! stays its own.

use std::process::Command;

const LIB: &str = "pub mod weather\n";
const WEATHER: &str = "pub struct Weather {\n    pub t: int,\n}\n\nimpl Weather {\n    pub fn new() -> Weather {\n        Weather { t: 3 }\n    }\n}\n\npub fn twice(x: int) -> int {\n    x * 2\n}\n\npub static mut COUNTER: int = 0\n\npub fn bump() -> int {\n    COUNTER = COUNTER + 1\n    COUNTER\n}\n";
const TESTS: &str = "use std::test\nuse crate::weather::Weather\nuse crate::weather::twice\nuse crate::weather::bump\n\n@test\nfn first() {\n    let w = Weather::new()\n    assert_eq(w.t, 3)\n    assert_eq(twice(4), 8)\n    assert_eq(bump(), 1)\n}\n\n@test\nfn second() {\n    assert_eq(twice(5), 10)\n    assert_eq(bump(), 1)\n}\n";

fn run() -> (bool, String) {
    run_args(&["tests/weather_test.wj"], &[])
}

/// The project with `weather_test.wj` and the `extra` test files, run with `args`.
fn run_args(args: &[&str], extra: &[(&str, &str)]) -> (bool, String) {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(root.join("wj.toml"), "[package]\nname = \"rs\"\nversion = \"0.1.0\"\n\n[lib]\nname = \"rs\"\n").unwrap();
    std::fs::write(root.join("src/lib.wj"), LIB).unwrap();
    std::fs::write(root.join("src/weather.wj"), WEATHER).unwrap();
    std::fs::write(root.join("tests/weather_test.wj"), TESTS).unwrap();
    for (name, text) in extra {
        std::fs::write(root.join("tests").join(name), text).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["test", "--interpret"])
        .args(args)
        .env("WJ_JIT_DEBUG", "1")
        .current_dir(root)
        .output()
        .expect("wj test");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

#[test]
fn the_project_is_resolved_once_for_the_tests_of_a_run() {
    let (_, text) = run();
    assert!(text.contains("[fast] resolveshare hits 1 misses 1"), "resolved more than once, or not counted:\n{text}");
}

#[test]
fn a_global_one_test_changes_is_not_seen_by_the_next() {
    let (ok, text) = run();
    // both tests expect the counter to start at 0: the second would see 1 if the first's change leaked
    assert!(ok, "a test saw another test's global:\n{text}");
}

/// Two test files are two programs (each is a module of its own), so the run resolves twice: a result is shared only
/// by the tests that load the same files.
#[test]
fn test_files_with_different_modules_are_resolved_separately() {
    let other = "use std::test\nuse crate::weather::twice\n\n@test\nfn other() {\n    assert_eq(twice(1), 2)\n}\n";
    let (ok, text) = run_args(&[], &[("other_test.wj", other)]);
    assert!(ok, "{text}");
    assert!(text.contains("[fast] resolveshare hits 1 misses 2"), "{text}");
}
