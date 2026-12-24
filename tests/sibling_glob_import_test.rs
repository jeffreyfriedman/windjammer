//! `use model::*` and `use model::{P, one}` beside `model.wj` name the sibling module, in every file of a program: the
//! compiled build writes the import from the module it stands in, as it does for `use model::P`, and runs what the
//! interpreter runs.

use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// A package of loose files (no `src/`): a test, a module it imports, and modules that one imports, one of them a folder.
const FILES: &[(&str, &str)] = &[
    ("wj.toml", "[package]\nname = \"loose\"\nversion = \"0.1.0\"\n"),
    ("model.wj", "pub struct P { n: int }\n\npub fn one() -> P { P { n: 1 } }\n"),
    ("shapes/mod.wj", "pub fn area(n: int) -> int { n * n }\n"),
    ("extra.wj", "use model::*\nuse shapes::*\n\npub fn two() -> int {\n    let p: P = one()\n    p.n + area(1)\n}\n"),
    ("group.wj", "use model::{P, one}\nuse shapes::{area}\n\npub fn three() -> int {\n    let p: P = one()\n    p.n + area(1) + 1\n}\n"),
    ("main.wj", "mod extra\nmod group\nmod model\nmod shapes\nuse extra::two\nuse group::three\nuse shapes::area\n\nfn main() {\n    println(\"${two()} ${three()} ${area(3)}\")\n}\n"),
    ("n_test.wj", "use extra::*\nuse group::{three}\n\n@test\nfn it_adds() {\n    assert_eq(two() + 1, three())\n}\n"),
];

fn package() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    std::fs::create_dir(dir.path().join("shapes")).expect("create dir");
    for (name, text) in FILES {
        std::fs::write(dir.path().join(name), text).expect("write");
    }
    dir
}

/// `wj args..` in `dir`: its output, or a panic with everything it said.
fn wj(dir: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_wj")).args(args).current_dir(dir).output().expect("wj");
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success(), "wj {args:?} failed:\n{out}{}", String::from_utf8_lossy(&o.stderr));
    out
}

// must-fail for both: let `sibling_module_path` (use_statement_generation.rs) answer nothing and the compiled program and the
// compiled test stop at `unresolved import` (E0432)

#[test]
fn a_program_whose_modules_import_all_or_a_group_of_a_sibling_runs_compiled_as_interpreted() {
    let dir = package();
    assert_eq!(wj(dir.path(), &["run", "--interpret", "main.wj"]), "2 3 9\n");
    let out = wj(dir.path(), &["run", "--compiled", "main.wj"]);
    assert!(out.ends_with("2 3 9\n"), "{out}");
}

#[test]
fn a_compiled_test_of_a_loose_package_reaches_a_module_of_a_module() {
    let dir = package();
    for engine in [&["test", "--interpret", "n_test.wj"][..], &["test", "n_test.wj"]] {
        let out = wj(dir.path(), engine);
        assert!(out.contains("1 passed"), "{engine:?}: {out}");
    }
}
