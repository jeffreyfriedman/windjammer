//! `@property_test` under `wj test --interpret`: `iterations` cases, one reported test with its case count, a failure
//! naming the iteration and the seed, and the same draws in a simulated world (`--simulate --seed N`).

use std::path::Path;
use std::process::{Command, Output};

fn wj(dir: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["test", "--interpret", "--timeout", "120"])
        .args(extra)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn project(src: &str) -> tempfile::TempDir {
    let t = tempfile::TempDir::new().unwrap();
    std::fs::write(t.path().join("p_test.wj"), src).unwrap();
    t
}

fn text(o: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn a_passing_property_runs_its_cases_as_one_test() {
    let t = project("@property_test(iterations=40)\nfn test_commutes(a: i32, b: i32) {\n    assert_eq(a / 2 + b / 2, b / 2 + a / 2)\n}\n");
    let o = wj(t.path(), &[]);
    let s = text(&o);
    assert!(o.status.success(), "{s}");
    assert!(s.contains("test_commutes ... ok (40 cases)"), "{s}");
    assert!(s.contains("1 passed"), "{s}");
}

#[test]
fn the_default_is_one_hundred_cases_and_cases_colon_works() {
    let t = project("@property_test\nfn test_a(x: u8) {\n    assert(x <= 255)\n}\n\n@property_test(cases: 7)\nfn test_b(x: bool) {\n    assert(x || !x)\n}\n");
    let s = text(&wj(t.path(), &[]));
    assert!(
        s.contains("test_a ... ok (100 cases)") && s.contains("test_b ... ok (7 cases)"),
        "{s}"
    );
}

#[test]
fn a_failing_property_names_the_iteration_and_the_seed() {
    let t = project(
        "@property_test(iterations=200, seed=7)\nfn test_small(x: u8) {\n    assert(x < 10)\n}\n",
    );
    let o = wj(t.path(), &[]);
    let s = text(&o);
    assert!(!o.status.success(), "{s}");
    assert!(
        s.contains("Property test failed on iteration") && s.contains("seed 7"),
        "{s}"
    );
}

#[test]
fn a_simulated_world_draws_the_same_cases_every_time() {
    let src = "@property_test(iterations=200)\nfn test_small(x: u8) {\n    assert(x < 10)\n}\n";
    let (a, b) = (project(src), project(src));
    let pick = |s: &str| {
        s.lines()
            .find(|l| l.contains("Property test failed"))
            .map(str::to_string)
    };
    let first = text(&wj(a.path(), &["--simulate", "--seed", "3"]));
    let second = text(&wj(b.path(), &["--simulate", "--seed", "3"]));
    assert!(pick(&first).is_some(), "{first}");
    assert_eq!(pick(&first), pick(&second));
}
