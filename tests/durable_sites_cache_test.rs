//! `wj test --interpret` asks where the journaled steps of every test file's program are
//! (`check::durable_sites`). The run's `SitesCache` analyzes each project once, however many of its test files ask,
//! and reads each file once (t-908260: a fresh walk and analysis per test file made the run quadratic in the
//! project's size). The gate counts the analyses and the file reads (no timing).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use windjammer::test_runner::interpreted::discover_specs_counted;

/// A package of `modules` modules (the first holds `first`) and `tests` test files of two tests each.
fn package(tag: &str, first: &str, modules: usize, tests: usize) -> Scratch {
    let dir = Scratch::new(&format!("sitescache-{tag}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(dir.join("wj.toml"), "[package]\nname = \"sc\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n").unwrap();
    let mods: String = (0..modules).map(|i| format!("pub mod m{i}\n")).collect();
    std::fs::write(dir.join("src/lib.wj"), mods).unwrap();
    for i in 0..modules {
        let text = if i == 0 { first.to_string() } else { format!("pub fn f{i}() -> i64 {{\n    {i}\n}}\n") };
        std::fs::write(dir.join(format!("src/m{i}.wj")), text).unwrap();
    }
    for t in 0..tests {
        let text = format!("use crate::m0::work\n\nfn test_a_{t}() {{\n    assert_eq(work(1), 2)\n}}\n\nfn test_b_{t}() {{\n    assert_eq(work(2), 3)\n}}\n");
        std::fs::write(dir.join(format!("tests/t{t}_test.wj")), text).unwrap();
    }
    dir
}

const DURABLE: &str = "pub durable fn work(n: i64) -> i64 {\n    println(\"step ${n}\")\n    n + 1\n}\n";
const PLAIN: &str = "pub fn work(n: i64) -> i64 {\n    n + 1\n}\n";

#[test]
fn a_project_is_analyzed_once_for_all_its_test_files() {
    for (modules, tests) in [(4, 3), (8, 12)] {
        let dir = package("durable", DURABLE, modules, tests);
        let (specs, analyses, counts) = discover_specs_counted(&dir).unwrap();
        assert_eq!(specs.len(), 2 * tests);
        assert!(specs.iter().all(|s| !s.durable_sites.is_empty()), "every test knows the journaled steps of its project");
        assert_eq!(analyses, 1, "{tests} test files of one project: {analyses} analyses");
        // lib.wj, the modules and the test files, each read once (and a little slack), never files x test files
        let files = 1 + modules + tests;
        assert!(counts.file_reads <= files + 2, "{modules} modules, {tests} test files: {} reads, more than {}", counts.file_reads, files + 2);
    }
}

#[test]
fn a_project_without_a_durable_fn_is_not_analyzed() {
    let dir = package("plain", PLAIN, 4, 3);
    let (specs, analyses, _) = discover_specs_counted(&dir).unwrap();
    assert_eq!(specs.len(), 6);
    assert!(specs.iter().all(|s| s.durable_sites.is_empty()));
    assert_eq!(analyses, 0);
}
