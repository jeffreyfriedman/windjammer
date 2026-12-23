//! `wj test --interpret` finds the program a test file runs in (walks, reads and parses its project) once per test
//! file, not once per test (t-908260: an 11-file tool spent 824 s loading the same program for each of its tests,
//! 1.2 s once the tests of a file shared it). The gate counts `TestProgram::find` calls through the run's
//! `ParseShare` (no timing).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::sync::Arc;
use windjammer::interpreter::parse_share::ParseShare;
use windjammer::interpreter::runner::run_specs_shared_with;
use windjammer::test_runner::interpreted::discover_specs;

fn test_file(count: usize) -> String {
    let mut s = String::from("use crate::double\n\n");
    for n in 0..count {
        s.push_str(&format!("fn test_t_{n}() {{\n    assert_eq(double({n}), {})\n}}\n\n", 2 * n));
    }
    s
}

fn project(tag: &str, tests: &[(&str, usize)]) -> Scratch {
    let dir = Scratch::new(&format!("loadcount-{tag}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(dir.join("wj.toml"), "[package]\nname = \"lc\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n").unwrap();
    std::fs::write(dir.join("src/lib.wj"), "pub fn double(n: i64) -> i64 {\n    n * 2\n}\n").unwrap();
    for (name, count) in tests {
        std::fs::write(dir.join("tests").join(name), test_file(*count)).unwrap();
    }
    dir
}

/// Run every test of a project with `tests` (file, test count); returns (tests run, programs found).
fn programs_found(tag: &str, tests: &[(&str, usize)]) -> (usize, u64) {
    let dir = project(tag, tests);
    let specs = discover_specs(&dir).unwrap();
    let share = Arc::new(ParseShare::new());
    let results = run_specs_shared_with(specs, None, None, None, Some(share.clone()));
    for r in &results {
        assert!(r.passed, "{}: {}", r.name, r.message);
    }
    (results.len(), share.programs_found())
}

#[test]
fn a_test_file_with_several_tests_loads_its_program_once() {
    let (ran, found) = programs_found("one", &[("a_test.wj", 6)]);
    assert_eq!(ran, 6);
    assert_eq!(found, 1, "6 tests of one file found their program {found} times");
}

#[test]
fn each_test_file_of_a_run_loads_its_program_once() {
    let (ran, found) = programs_found("two", &[("a_test.wj", 5), ("b_test.wj", 1), ("c_test.wj", 3)]);
    assert_eq!(ran, 9);
    assert_eq!(found, 3, "9 tests in 3 files found their programs {found} times");
}
