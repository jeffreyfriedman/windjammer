#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
    feature = "integration_tests",
))]

//! Methods a package adds to another package's type (an inherent `impl Graph` in a package that imports `Graph` from a
//! dependency) resolve by one rule in every engine: the interpreter's two engines and the compiled build print the
//! same thing, or all refuse the program before it runs.
//!
//! 1. The type's own inherent method wins over every extension method; among extension methods only those of the
//!    packages the calling module imports (or belongs to) are candidates.
//! 2. Two imported packages that both add the method is an ambiguity (WJ0223), never a pick, reported by `wj check`,
//!    `wj build` and the interpreter's loader, before `main` runs.
//! 3. Every module of the extending package sees its own package's added methods, subdirectory modules too.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn manifest(name: &str, lib: bool, deps: &[&str]) -> String {
    let mut s = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n");
    if lib {
        s.push_str("\n[lib]\n");
    }
    if !deps.is_empty() {
        s.push_str("\n[dependencies]\n");
        for d in deps {
            s.push_str(&format!("{d} = {{ path = \"../{d}\" }}\n"));
        }
    }
    s
}

/// `xc_core` declares `Graph` (with an inherent `f` returning `total + 1` when `own_f`).
fn core(root: &Path, own_f: bool) {
    write(
        &root.join("xc_core/wj.toml"),
        &manifest("xc_core", true, &[]),
    );
    write(&root.join("xc_core/src/mod.wj"), "pub mod graph\n");
    let f = if own_f {
        "\n    pub fn f(self) -> int {\n        self.total + 1\n    }\n"
    } else {
        ""
    };
    write(
        &root.join("xc_core/src/graph.wj"),
        &format!("pub struct Graph {{\n    pub total: int,\n}}\n\nimpl Graph {{\n    pub fn new() -> Graph {{\n        Graph {{ total: 1000 }}\n    }}\n{f}}}\n"),
    );
}

/// A package `name` whose module `optim` adds `f` (returning `total + value`) to `xc_core`'s `Graph`.
fn extension(root: &Path, name: &str, value: i64) {
    write(
        &root.join(format!("{name}/wj.toml")),
        &manifest(name, true, &["xc_core"]),
    );
    write(&root.join(format!("{name}/src/mod.wj")), "pub mod optim\n");
    write(
        &root.join(format!("{name}/src/optim.wj")),
        &format!("use xc_core::graph::Graph\n\nimpl Graph {{\n    pub fn f(self) -> int {{\n        self.total + {value}\n    }}\n}}\n"),
    );
}

fn app(root: &Path, deps: &[&str], main: &str) {
    write(&root.join("app/wj.toml"), &manifest("xc_app", false, deps));
    write(&root.join("app/src/main.wj"), main);
}

fn wj(root: &Path, args: &[&str]) -> Output {
    Command::new(WJ)
        .args(args)
        .current_dir(root.join("app"))
        .env("NO_COLOR", "1")
        .output()
        .expect("run wj")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// stdout of the program under both interpreter engines and compiled; every run must succeed and all three agree. The
/// entry-file build (`wj build src/main.wj`, one crate with no package library) must compile too.
fn same_output_everywhere(root: &Path) -> String {
    let entry = wj(
        root,
        &["build", "src/main.wj", "-o", "../entry_out", "--check"],
    );
    assert!(
        entry.status.success(),
        "`wj build src/main.wj` failed:\n{}",
        text(&entry)
    );
    let mut outs = Vec::new();
    for args in [
        &[
            "run",
            "--interpret",
            "--no-lint",
            "--engine",
            "walker",
            "src/main.wj",
        ][..],
        &[
            "run",
            "--interpret",
            "--no-lint",
            "--engine",
            "resolved",
            "src/main.wj",
        ][..],
        &["run", "--compiled", "src/main.wj"][..],
    ] {
        let o = wj(root, args);
        assert!(
            o.status.success(),
            "`wj {}` failed:\n{}",
            args.join(" "),
            text(&o)
        );
        outs.push((
            args.join(" "),
            String::from_utf8_lossy(&o.stdout).to_string(),
        ));
    }
    for (args, out) in &outs[1..] {
        assert_eq!(
            out, &outs[0].1,
            "`wj {args}` and `wj {}` print different things",
            outs[0].0
        );
    }
    outs.remove(0).1
}

/// Every engine refuses the program before `main` starts (it would print `start`), with `code` and every one of `names`.
fn refused_everywhere(root: &Path, code: &str, names: &[&str]) {
    for args in [
        &["check", "src/main.wj"][..],
        &[
            "run",
            "--interpret",
            "--no-lint",
            "--engine",
            "walker",
            "src/main.wj",
        ][..],
        &[
            "run",
            "--interpret",
            "--no-lint",
            "--engine",
            "resolved",
            "src/main.wj",
        ][..],
        &["build", "src/main.wj", "-o", "../out", "--no-cargo"][..],
    ] {
        let o = wj(root, args);
        let all = text(&o);
        assert!(
            !o.status.success(),
            "`wj {}` must refuse the program:\n{all}",
            args.join(" ")
        );
        assert!(
            !String::from_utf8_lossy(&o.stdout).contains("start"),
            "`wj {}` started the program:\n{all}",
            args.join(" ")
        );
        for want in std::iter::once(&code).chain(names) {
            assert!(
                all.contains(want),
                "`wj {}` must name `{want}`:\n{all}",
                args.join(" ")
            );
        }
    }
}

/// Rule 1: a dependency's own inherent `f` beats the `f` an imported package adds (the interpreter used to run the added one).
#[test]
fn the_types_own_method_beats_an_imported_extension_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    core(tmp.path(), true);
    extension(tmp.path(), "xc_ext", 100);
    app(
        tmp.path(),
        &["xc_core", "xc_ext"],
        "use xc_core::graph::Graph\nuse xc_ext::optim\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.f()}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(tmp.path()), "1001\n");
}

/// Rule 2: two imported packages both add `f`: WJ0223 naming both and the call, before the program runs.
#[test]
fn a_method_two_imported_packages_add_is_refused_before_running_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    core(tmp.path(), false);
    extension(tmp.path(), "xc_one", 1);
    extension(tmp.path(), "xc_two", 2);
    app(
        tmp.path(),
        &["xc_core", "xc_one", "xc_two"],
        "use xc_core::graph::Graph\nuse xc_one::optim\nuse xc_two::optim as other\n\nfn main() {\n    println(\"start\")\n    let g = Graph::new()\n    println(\"${g.f()}\")\n}\n",
    );
    refused_everywhere(tmp.path(), "WJ0223", &["xc_one", "xc_two", "main.wj:8"]);
}

/// Rule 2's positive case and rule 1's import filter: with only `xc_two` imported, its `f` runs (compiled builds used
/// to import every dependency's extension trait and fail with E0034).
#[test]
fn only_the_imported_packages_method_answers_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    core(tmp.path(), false);
    extension(tmp.path(), "xc_one", 1);
    extension(tmp.path(), "xc_two", 2);
    app(
        tmp.path(),
        &["xc_core", "xc_one", "xc_two"],
        "use xc_core::graph::Graph\nuse xc_two::optim\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.f()}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(tmp.path()), "1002\n");
}

/// Rule 1: a package the module does not import adds no method there (WJ0015, naming the package), before running.
#[test]
fn a_method_only_an_unimported_package_adds_is_refused_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    core(tmp.path(), false);
    extension(tmp.path(), "xc_ext", 7);
    app(
        tmp.path(),
        &["xc_core", "xc_ext"],
        "use xc_core::graph::Graph\n\nfn main() {\n    println(\"start\")\n    let g = Graph::new()\n    println(\"${g.f()}\")\n}\n",
    );
    refused_everywhere(tmp.path(), "WJ0015", &["xc_ext"]);
}

/// Rule 3: a subdirectory module of the extending package calls its own package's added method (compiled builds used
/// to fail with WJ0015 there: only the root modules saw the trait).
#[test]
fn a_subdirectory_module_sees_its_own_packages_method_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    core(root, false);
    extension(root, "xc_ext", 7);
    write(
        &root.join("xc_ext/src/mod.wj"),
        "pub mod optim\npub mod sub\n",
    );
    write(&root.join("xc_ext/src/sub/mod.wj"), "pub mod caller\n");
    write(
        &root.join("xc_ext/src/sub/caller.wj"),
        "use xc_core::graph::Graph\n\npub fn run() -> int {\n    let g = Graph::new()\n    g.f()\n}\n",
    );
    app(
        root,
        &["xc_core", "xc_ext"],
        "use xc_ext::sub::caller\n\nfn main() {\n    println(\"${caller::run()}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(root), "1007\n");
}

/// Rule 3 for a program package: `main.wj` and a subdirectory module both call the method the program's own module adds
/// to a dependency's type (the compiled `main.rs` imports the package library's trait, never a second copy of it).
#[test]
fn a_programs_own_extension_answers_in_main_and_in_a_subdirectory_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    core(root, false);
    write(
        &root.join("app/src/ext.wj"),
        "use xc_core::graph::Graph\n\nimpl Graph {\n    pub fn g(self) -> int {\n        self.total + 40\n    }\n}\n",
    );
    write(&root.join("app/src/sub/mod.wj"), "pub mod user\n");
    write(
        &root.join("app/src/sub/user.wj"),
        "use xc_core::graph::Graph\n\npub fn run() -> int {\n    Graph::new().g()\n}\n",
    );
    app(
        root,
        &["xc_core"],
        "mod ext\nmod sub\n\nuse xc_core::graph::Graph\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.g()} ${sub::user::run()}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(root), "1040 1040\n");
}

/// Extension traits are named after the module that declares them, so two dependencies and the program itself, each
/// extending `Graph` from a module called `optim`, declare three traits of one name (`GraphExt_optim`). Every import of
/// one is anonymous (`use .. as _;`) and none may be dropped as a duplicate: each package's method answers, in the
/// program's root and in a subdirectory module.
#[test]
fn same_named_extension_traits_all_answer_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    core(root, false);
    let optim = |package: &str, method: &str, value: i64| {
        write(
            &root.join(format!("{package}/src/optim.wj")),
            &format!("use xc_core::graph::Graph\n\nimpl Graph {{\n    pub fn {method}(self) -> int {{\n        self.total + {value}\n    }}\n}}\n"),
        );
    };
    for (package, method, value) in [("xc_one", "from_one", 1), ("xc_two", "from_two", 2)] {
        extension(root, package, value);
        optim(package, method, value);
    }
    optim("app", "from_app", 3);
    write(&root.join("app/src/sub/mod.wj"), "pub mod user\n");
    write(
        &root.join("app/src/sub/user.wj"),
        "use xc_core::graph::Graph\nuse xc_one::optim as one\nuse xc_two::optim as two\n\npub fn run() -> int {\n    let g = Graph::new()\n    g.from_one() + g.from_two() + g.from_app()\n}\n",
    );
    app(
        root,
        &["xc_core", "xc_one", "xc_two"],
        "mod optim\nmod sub\n\nuse xc_core::graph::Graph\nuse xc_one::optim as one\nuse xc_two::optim as two\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.from_one()} ${g.from_two()} ${g.from_app()} ${sub::user::run()}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(root), "1001 1002 1003 3006\n");
}

/// `Graph::new().f()` in a module that imports `package` (whose module `optim` adds `f`).
fn caller_importing(package: &str) -> String {
    format!("use xc_core::graph::Graph\nuse {package}::optim\n\npub fn run() -> int {{\n    Graph::new().f()\n}}\n")
}

/// Rule 3 for modules at the program's root: the module that adds the method, a sibling, and `main.wj` all call it. A
/// compiled program with `mod` lines holds these modules twice (in the package library and in the binary, whose
/// `main.rs` globs the library), and only one copy's trait may answer in each.
#[test]
fn a_programs_own_extension_answers_in_its_root_modules_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    core(root, false);
    write(
        &root.join("app/src/ext.wj"),
        "use xc_core::graph::Graph\n\nimpl Graph {\n    pub fn g(self) -> int {\n        self.total + 40\n    }\n}\n\npub fn via(x: Graph) -> int {\n    x.g()\n}\n",
    );
    write(
        &root.join("app/src/user.wj"),
        "use xc_core::graph::Graph\n\npub fn run() -> int {\n    Graph::new().g() + 1\n}\n",
    );
    app(
        root,
        &["xc_core"],
        "mod ext\nmod user\n\nuse xc_core::graph::Graph\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.g()} ${user::run()} ${ext::via(g)}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(root), "1040 1041 1040\n");
}

/// Rule 1 is decided per calling module: `main.wj` imports `xc_one`, a module beside it and one in a subdirectory import
/// `xc_two`, and each call runs the method of its own module's import (a child never inherits the crate root's).
#[test]
fn each_module_answers_by_its_own_imports_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    core(root, false);
    extension(root, "xc_one", 1);
    extension(root, "xc_two", 2);
    write(&root.join("app/src/user.wj"), &caller_importing("xc_two"));
    write(&root.join("app/src/sub/mod.wj"), "pub mod deep\n");
    write(
        &root.join("app/src/sub/deep.wj"),
        &caller_importing("xc_two"),
    );
    app(
        root,
        &["xc_core", "xc_one", "xc_two"],
        "mod user\nmod sub\n\nuse xc_core::graph::Graph\nuse xc_one::optim\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.f()} ${user::run()} ${sub::deep::run()}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(root), "1001 1002 1002\n");
}

/// `main.wj` itself adds the method: it answers there, and the package's other modules still build (their library cannot
/// name a trait the binary declares).
#[test]
fn an_extension_in_main_answers_beside_other_modules_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    core(root, false);
    write(
        &root.join("app/src/user.wj"),
        "pub fn run() -> int {\n    5\n}\n",
    );
    app(
        root,
        &["xc_core"],
        "mod user\n\nuse xc_core::graph::Graph\n\nimpl Graph {\n    pub fn g(self) -> int {\n        self.total + 40\n    }\n}\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.g()} ${user::run()}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(root), "1040 5\n");
}

/// A directory module's `mod.wj` adds the method, and `main.wj` and a module below it call it.
#[test]
fn an_extension_in_a_mod_file_answers_above_and_below_it_in_every_engine() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    core(root, false);
    write(
        &root.join("app/src/sub/mod.wj"),
        "pub mod user\n\nuse xc_core::graph::Graph\n\nimpl Graph {\n    pub fn g(self) -> int {\n        self.total + 40\n    }\n}\n",
    );
    write(
        &root.join("app/src/sub/user.wj"),
        "use xc_core::graph::Graph\n\npub fn run() -> int {\n    Graph::new().g() + 1\n}\n",
    );
    app(
        root,
        &["xc_core"],
        "mod sub\n\nuse xc_core::graph::Graph\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.g()} ${sub::user::run()}\")\n}\n",
    );
    assert_eq!(same_output_everywhere(root), "1040 1041\n");
}
