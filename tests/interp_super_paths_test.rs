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

//! `use super::foo::Foo` in a test file (`src/c/foo_test.wj`) resolves like `use crate::c::foo::Foo`
//! under `wj test --interpret` (audit 2026-12-09, rank 2).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(dir: &Path, name: &str, content: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn project(use_line: &str) -> TempDir {
    let d = TempDir::new().unwrap();
    write(d.path(), "wj.toml", "[package]\nname = \"r\"\nversion = \"0.1.0\"\n");
    write(d.path(), "src/c/foo.wj", "pub struct Foo { pub n: int }\nimpl Foo {\n    pub fn new() -> Foo {\n        Foo { n: 1 }\n    }\n}\n");
    write(d.path(), "src/c/foo_test.wj", &format!("{use_line}\n@test\nfn test_new() {{\n    assert_eq(Foo::new().n, 1)\n}}\n"));
    d
}

fn run(d: &Path) -> (Output, String) {
    let o = Command::new(WJ).args(["test", "--interpret"]).current_dir(d).output().unwrap();
    let s = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    (o, s)
}

#[test]
fn super_use_in_test_file_resolves_like_crate_path() {
    let d = project("use super::foo::Foo");
    let (o, s) = run(d.path());
    assert!(o.status.success(), "{s}");
    assert!(s.contains("1 passed; 0 failed"), "{s}");
}

#[test]
fn crate_use_in_test_file_still_resolves() {
    let d = project("use crate::c::foo::Foo");
    let (o, s) = run(d.path());
    assert!(o.status.success(), "{s}");
    assert!(s.contains("1 passed; 0 failed"), "{s}");
}
