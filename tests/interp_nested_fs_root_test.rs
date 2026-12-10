#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! A test file of a nested project (`sub/wj.toml`) run from the outer root checks and resolves relative `fs` paths
//! against its own project root, as when run from `sub/` (audit 2026-12-09, rank 3).

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(dir: &Path, name: &str, content: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn run(cwd: &Path) -> (bool, String) {
    let o = Command::new(WJ).args(["test", "--interpret"]).current_dir(cwd).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

fn nested() -> TempDir {
    let d = TempDir::new().unwrap();
    write(d.path(), "wj.toml", "[package]\nname = \"outer\"\nversion = \"0.1.0\"\n");
    write(d.path(), "sub/wj.toml", "[package]\nname = \"inner\"\nversion = \"0.1.0\"\n");
    write(d.path(), "sub/data.txt", "hello");
    write(
        d.path(),
        "sub/tests/b_test.wj",
        "use std::fs\n\n@test\nfn test_rel_path_in_nested_project() {\n    assert(!fs.exists(\"build/nope\"))\n}\n\n@test\nfn test_reads_a_file_of_its_own_project() {\n    assert_eq(fs.read_to_string(\"data.txt\").unwrap(), \"hello\")\n}\n",
    );
    d
}

#[test]
fn nested_project_test_run_from_outer_root_passes() {
    let d = nested();
    let (ok, s) = run(d.path());
    assert!(ok, "{s}");
    assert!(s.contains("2 passed; 0 failed"), "{s}");
}

#[test]
fn nested_project_test_run_from_its_own_dir_passes() {
    let d = nested();
    let (ok, s) = run(&d.path().join("sub"));
    assert!(ok, "{s}");
    assert!(s.contains("2 passed; 0 failed"), "{s}");
}
