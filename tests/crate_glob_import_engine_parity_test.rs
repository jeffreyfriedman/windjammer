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

//! `use vs::*` on a Rust crate dependency brings the crate's functions and types into scope in an interpreted run, as it
//! does in the compiled build. Every program runs in both engines against real path crates; the expected
//! lines come from the crates' own source below.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// `(name, src/lib.rs, rust/<name>.wji)`
const VS: (&str, &str, &str) = (
    "vs",
    "pub fn twice(n: i64) -> i64 { n * 2 }\npub fn late(n: i64) -> i64 { n + 1000 }\npub struct Counter { n: i64 }\nimpl Counter {\n    pub fn new(n: i64) -> Counter { Counter { n } }\n    pub fn get(&self) -> i64 { self.n }\n}\n",
    "pub struct Counter {}\nimpl Counter {\n    pub fn new(n: i64) -> Counter\n    pub fn get(&self) -> i64\n}\npub fn twice(n: i64) -> i64\npub fn late(n: i64) -> i64\n",
);
const TWO: (&str, &str, &str) = (
    "two",
    "pub fn triple(n: i64) -> i64 { n * 3 }\npub fn twice(n: i64) -> i64 { n * 20 }\n",
    "pub fn triple(n: i64) -> i64\npub fn twice(n: i64) -> i64\n",
);

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A project with both crates as path dependencies and `files` under `src/`.
fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    let mut deps = String::new();
    for (name, lib, surface) in [VS, TWO] {
        deps += &format!("{name} = {{ path = \"../{name}\" }}\n");
        write(
            &tmp.path().join(name).join("Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        );
        write(&tmp.path().join(name).join("src/lib.rs"), lib);
        write(&app.join(format!("rust/{name}.wji")), surface);
    }
    write(&app.join("wj.toml"), &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{deps}\n[capabilities]\nffi = [\"vs\", \"two\"]\n"));
    for (name, text) in files {
        write(&app.join("src").join(name), text);
    }
    tmp
}

fn run(project: &tempfile::TempDir, engine: &str) -> Output {
    Command::new(WJ)
        .args(["run", engine, "--no-lint"])
        .current_dir(project.path().join("app"))
        .env_remove("WJ_CAPS")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{:?}\n{}\n{}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn both_engines_print(files: &[(&str, &str)], expected: &str) {
    let p = project(files);
    let i = run(&p, "--interpret");
    assert!(i.status.success(), "interpreted: {}", text(&i));
    assert_eq!(
        String::from_utf8_lossy(&i.stdout),
        expected,
        "interpreted: {}",
        text(&i)
    );
    let c = run(&p, "--compiled");
    // the build's own progress lines come first
    assert!(
        c.status.success() && String::from_utf8_lossy(&c.stdout).ends_with(expected),
        "compiled: {}",
        text(&c)
    );
}

#[test]
fn a_glob_brings_in_functions_types_and_function_values() {
    both_engines_print(
        &[("main.wj", "use vs::*\n\nfn main() {\n    let c = Counter::new(3)\n    let f = twice\n    println(\"${twice(4)} ${c.get()} ${f(5)}\")\n}\n")],
        "8 3 10\n",
    );
}

/// The glob belongs to the module that writes it, and the crate's full path keeps working next to it.
#[test]
fn a_glob_in_another_module_and_the_full_path_beside_it() {
    both_engines_print(
        &[
            (
                "main.wj",
                "mod geo\n\nfn main() {\n    println(\"${geo::go(4)} ${vs::twice(1)}\")\n}\n",
            ),
            (
                "geo.wj",
                "use vs::*\n\npub fn go(n: i64) -> i64 { twice(n) + vs::late(n) }\n",
            ),
        ],
        "1012 2\n",
    );
}

/// The program's own function and type, and a named import, win over a glob; a local wins over everything.
#[test]
fn what_the_program_names_itself_wins_over_the_glob() {
    both_engines_print(
        &[(
            "main.wj",
            "use vs::*\nuse two::triple\n\nstruct Counter { k: i64 }\n\nimpl Counter {\n    fn make(k: i64) -> Counter { Counter { k: k } }\n    fn get(self) -> i64 { self.k + 100 }\n}\n\nfn twice(n: i64) -> i64 { n * 7 }\n\nfn main() {\n    let late = |n: i64| n\n    println(\"${twice(1)} ${late(5)} ${Counter::make(3).get()} ${triple(2)}\")\n}\n",
        )],
        "7 5 103 6\n",
    );
}

/// Globs of two crates, and of a crate and of std in either order: each name comes from the one that has it.
#[test]
fn globs_of_two_crates_and_of_std_work_side_by_side() {
    both_engines_print(
        &[("main.wj", "use vs::*\nuse two::*\nuse std::math::*\n\nfn main() {\n    println(\"${triple(4)} ${late(1)} ${abs_i64(-3)}\")\n}\n")],
        "12 1001 3\n",
    );
    both_engines_print(
        &[("main.wj", "use std::math::*\nuse vs::*\nuse std::math\n\nfn main() {\n    println(\"${late(1)} ${abs_i64(-3)} ${math::abs_i64(-4)}\")\n}\n")],
        "1001 3 4\n",
    );
}

/// A name that two globs bring in is ambiguous: rustc refuses it, and the interpreter does not pick one.
#[test]
fn a_name_from_two_globs_is_refused_by_both_engines() {
    let p = project(&[(
        "main.wj",
        "use vs::*\nuse two::*\n\nfn main() {\n    println(\"${twice(4)}\")\n}\n",
    )]);
    let i = run(&p, "--interpret");
    let err = String::from_utf8_lossy(&i.stderr).into_owned();
    assert!(
        !i.status.success() && err.contains("`twice` is ambiguous: `vs::twice` or `two::twice`"),
        "{}",
        text(&i)
    );
    let c = run(&p, "--compiled");
    assert!(
        !c.status.success() && String::from_utf8_lossy(&c.stderr).contains("`twice` is ambiguous"),
        "{}",
        text(&c)
    );
}

/// The same imports written in a function body, where they are nearer than the program's own items of the name.
#[test]
fn a_crate_imported_in_a_function_body() {
    both_engines_print(
        &[("main.wj", "fn twice(n: i64) -> i64 { n * 7 }\n\nfn all(n: i64) -> i64 {\n    use vs::*\n    let c: Counter = Counter::new(n)\n    twice(c.get()) + late(0)\n}\n\nfn named() -> i64 {\n    use vs::*\n    use two::twice\n    twice(1)\n}\n\nfn main() {\n    use vs::Counter\n    use two::triple as t\n    let c: Counter = Counter::new(5)\n    println(\"${all(4)} ${named()} ${c.get()} ${t(2)} ${twice(1)}\")\n}\n")],
        "1008 20 5 6 7\n",
    );
}

/// Only a type that the module's own scope binds hides a crate glob's `Counter::new`: a private `Counter` declared in
/// another module, which `main` never imports, does not. Must fail: deciding by the program-wide type table (any
/// `Counter` anywhere) makes the interpreter reject `Counter::new` here while the compiled build runs the crate's.
#[test]
fn a_type_of_an_unrelated_module_does_not_hide_the_glob() {
    both_engines_print(
        &[
            (
                "main.wj",
                "mod other\n\nuse vs::*\n\nfn main() {\n    println(\"${Counter::new(3).get()} ${other::count()}\")\n}\n",
            ),
            (
                "other.wj",
                "struct Counter { pub k: i64 }\n\nimpl Counter {\n    pub fn make(k: i64) -> Counter { Counter { k: k } }\n}\n\npub fn count() -> i64 { Counter::make(40).k + 2 }\n",
            ),
        ],
        "3 42\n",
    );
}

/// A `Counter` that a `use` brings into the module's scope by name still wins over the crate glob, as the program's own
/// declaration does.
#[test]
fn a_type_imported_from_a_program_module_wins_over_the_glob() {
    both_engines_print(
        &[
            (
                "main.wj",
                "mod other\n\nuse vs::*\nuse other::Counter\n\nfn main() {\n    println(\"${Counter::make(3).get()}\")\n}\n",
            ),
            (
                "other.wj",
                "pub struct Counter { pub k: i64 }\n\nimpl Counter {\n    pub fn make(k: i64) -> Counter { Counter { k: k } }\n    pub fn get(self) -> i64 { self.k + 100 }\n}\n",
            ),
        ],
        "103\n",
    );
}
