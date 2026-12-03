#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
))]

//! A program started from one file is checked as a whole: every module it reaches gets the error checks a project build
//! runs, at every entry point (`wj check`, `wj build --no-cargo`, `wj run --compiled`, `wj run --interpret` on both
//! engines, `wj test` on both engines). The case that matters most is a lost write (ADR-0049, WJ0208): a changed by-value
//! loop copy in a module of a script must stop the program, never run with the write dropped.

use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const MANIFEST: &str = "[package]\nname = \"geom\"\nversion = \"0.1.0\"\n";
const SCRIPT: &str = "use crate::csg::make\n\nfn main() {\n    let mut t = make()\n    t.slide(10)\n    println(\"${t.nodes[0].x} ${t.nodes[1].x}\")\n}\n";
const TEST_FILE: &str = "use crate::csg::make\n\n@test\nfn slides() {\n    let mut t = make()\n    t.slide(10)\n    assert_eq(t.nodes[0].x, 11)\n}\n";
/// The lost write: the loop changes copies of the nodes.
const LOST: &str = "for mut node in self.nodes";
/// The loop that writes the elements.
const KEPT: &str = "for node in mut self.nodes";

/// The module whose method writes every node, with the loop `head`.
fn csg(head: &str) -> String {
    format!(
        "pub struct Node {{\n    pub x: int,\n}}\n\npub struct Tree {{\n    pub nodes: Vec<Node>,\n}}\n\nimpl Tree {{\n    pub fn slide(self, d: int) {{\n        {head} {{\n            node.x = node.x + d\n        }}\n    }}\n}}\n\npub fn make() -> Tree {{\n    Tree {{ nodes: [Node {{ x: 1 }}, Node {{ x: 2 }}] }}\n}}\n"
    )
}

fn write(dir: &Path, rel: &str, text: &str) -> PathBuf {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, text).unwrap();
    p
}

fn wj(dir: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(WJ)
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("WJ_CARGO_TARGET_ROOT", dir.join(".cache"))
        .output()
        .expect("run wj");
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// Every way a script starts a program.
const ENTRIES: [(&str, &[&str]); 5] = [
    ("check", &["check"]),
    ("build --no-cargo", &["build", "--no-cargo", "-o", "out"]),
    ("run --compiled", &["run", "--compiled"]),
    ("run --interpret --engine walker", &["run", "--interpret", "--engine", "walker"]),
    ("run --interpret --engine resolved", &["run", "--interpret", "--engine", "resolved"]),
];

/// `script` stops with `code`, naming `module`, at every entry point, and prints nothing of its own.
fn stops_everywhere(dir: &Path, script: &str, code: &str, module: &str) {
    for (name, args) in ENTRIES {
        let (ok, text) = wj(dir, &[args, &[script]].concat());
        assert!(!ok, "`{name}` accepted it:\n{text}");
        assert!(text.contains(code) && text.contains(module), "`{name}` must report {code} in {module}:\n{text}");
        assert!(!text.lines().any(|l| l == "1 2" || l == "11 12"), "`{name}` ran the program:\n{text}");
    }
    assert!(!dir.join("out").exists(), "a refused build must not generate code");
}

/// `script` is accepted everywhere and every run prints `printed`.
fn runs_everywhere(dir: &Path, script: &str, printed: &str) {
    for (name, args) in ENTRIES {
        let (ok, text) = wj(dir, &[args, &[script]].concat());
        assert!(ok, "`{name}` refused it:\n{text}");
        if name.starts_with("run") {
            assert!(text.lines().any(|l| l == printed), "`{name}` must print {printed}:\n{text}");
        }
    }
}

/// A package with a script in `tools/` and a library module it uses.
fn package(head: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "wj.toml", MANIFEST);
    write(d.path(), "src/lib.wj", "pub mod csg\n");
    write(d.path(), "src/csg.wj", &csg(head));
    write(d.path(), "tools/t.wj", SCRIPT);
    d
}

#[test]
fn a_lost_write_in_a_scripts_module_stops_every_entry_point() {
    stops_everywhere(package(LOST).path(), "tools/t.wj", "WJ0208", "src/csg.wj");
}

#[test]
fn the_writing_loop_in_a_scripts_module_works_everywhere() {
    runs_everywhere(package(KEPT).path(), "tools/t.wj", "11 12");
}

/// The script names only `outer`, which names `csg`; written with a braced import, which the compiled build follows too.
#[test]
fn a_lost_write_in_a_module_reached_through_another_module_stops_every_entry_point() {
    for (head, stops) in [(LOST, true), (KEPT, false)] {
        let d = package(head);
        write(d.path(), "src/lib.wj", "pub mod csg\npub mod outer\n");
        write(d.path(), "src/outer.wj", "use crate::{csg}\n\npub fn moved() -> int {\n    let mut t = csg::make()\n    t.slide(10)\n    t.nodes[0].x + t.nodes[1].x\n}\n");
        write(d.path(), "tools/t.wj", "use crate::outer::moved\n\nfn main() {\n    println(\"${moved()} 12\")\n}\n");
        if stops {
            stops_everywhere(d.path(), "tools/t.wj", "WJ0208", "src/csg.wj");
        } else {
            runs_everywhere(d.path(), "tools/t.wj", "23 12");
        }
    }
}

/// No `wj.toml`: the script's `use crate::` and bare `use` name files beside it.
#[test]
fn a_lost_write_in_a_module_beside_a_loose_script_stops_every_entry_point() {
    for script in [SCRIPT.to_string(), SCRIPT.replace("use crate::csg::make", "mod csg\nuse csg::make")] {
        for (head, stops) in [(LOST, true), (KEPT, false)] {
            let d = tempfile::tempdir().unwrap();
            write(d.path(), "csg.wj", &csg(head));
            write(d.path(), "t.wj", &script);
            if stops {
                stops_everywhere(d.path(), "t.wj", "WJ0208", "csg.wj");
            } else {
                runs_everywhere(d.path(), "t.wj", "11 12");
            }
        }
    }
}

/// WJ0051 (a local changed without `mut`) in a script's module, the other rule for what a program changes.
#[test]
fn a_missing_mut_in_a_scripts_module_stops_every_entry_point() {
    let d = package(KEPT);
    let module = csg(KEPT).replace("    Tree { nodes: [Node { x: 1 }, Node { x: 2 }] }", "    let n = 1\n    n = n + 1\n    Tree { nodes: [Node { x: n }, Node { x: 2 }] }");
    write(d.path(), "src/csg.wj", &module);
    stops_everywhere(d.path(), "tools/t.wj", "WJ0051", "src/csg.wj");
}

/// `wj test` stops on it on both engines, for a test of a package and for a test file that is a program of its own.
#[test]
fn a_lost_write_stops_the_tests_on_both_engines() {
    for with_package in [true, false] {
        for (head, stops) in [(LOST, true), (KEPT, false)] {
            let d = tempfile::tempdir().unwrap();
            let file = if with_package {
                write(d.path(), "wj.toml", MANIFEST);
                write(d.path(), "src/lib.wj", "pub mod csg\n");
                write(d.path(), "src/csg.wj", &csg(head));
                "tests/slide_test.wj"
            } else {
                write(d.path(), "csg.wj", &csg(head));
                "slide_test.wj"
            };
            write(d.path(), file, TEST_FILE);
            // a compiled test of a file outside any package is built with the package's crates only
            let modes: &[&[&str]] = if with_package { &[&["test"], &["test", "--interpret"]] } else { &[&["test", "--interpret"]] };
            for mode in modes {
                let (ok, text) = wj(d.path(), &[mode, &[file][..]].concat());
                if stops {
                    assert!(!ok && text.contains("WJ0208") && text.contains("csg.wj"), "{mode:?} (package: {with_package}):\n{text}");
                } else {
                    assert!(ok, "{mode:?} (package: {with_package}):\n{text}");
                }
            }
        }
    }
}

/// A module the script does not reach is not part of its program: its errors are not the script's.
#[test]
fn an_unreached_file_is_not_part_of_the_program() {
    let d = package(KEPT);
    write(d.path(), "src/other.wj", "pub fn f() -> int {\n    let n = 1\n    n = n + 1\n    n\n}\n");
    write(d.path(), "tools/other_tool.wj", "fn main() {\n    let n = 1\n    n = n + 1\n}\n");
    runs_everywhere(d.path(), "tools/t.wj", "11 12");
}

/// A method is found in the module that declares it, with no other module checked alongside (the program the
/// report was made from named this WJ0015 at `wj check`).
#[test]
fn a_method_declared_in_a_scripts_module_is_known_to_the_check() {
    let d = package(KEPT);
    write(d.path(), "src/csg.wj", &csg(KEPT).replace("slide", "shift"));
    write(d.path(), "tools/t.wj", &SCRIPT.replace("slide", "shift"));
    runs_everywhere(d.path(), "tools/t.wj", "11 12");
}

/// The files checked contain every file compiled, over the ways a script can name a module: a compiled file that was not
/// checked is where a lost write hides.
#[test]
fn every_compiled_file_of_a_script_is_checked() {
    let module = |n: &str| format!("pub fn f_{n}() -> int {{\n    let n = 1\n    n = n + 1\n    n\n}}\n");
    let layouts: [(&str, &str, &str); 8] = [
        ("tools/t.wj", "use crate::m::f_m\nfn main() { println(\"${f_m()}\") }\n", "src/m.wj"),
        ("tools/t.wj", "use crate::{m}\nfn main() { println(\"${m::f_m()}\") }\n", "src/m.wj"),
        ("tools/t.wj", "use crate::m::{f_m}\nfn main() { println(\"${f_m()}\") }\n", "src/m/mod.wj"),
        ("tools/t.wj", "mod m\nfn main() { println(\"${m::f_m()}\") }\n", "tools/m.wj"),
        ("tools/t.wj", "use m::f_m\nfn main() { println(\"${f_m()}\") }\n", "tools/m.wj"),
        ("tools/t.wj", "use m::f_m\nfn main() { println(\"${f_m()}\") }\n", "tools/m/mod.wj"),
        ("tools/t.wj", "mod m\nfn main() { println(\"${m::f_m()}\") }\n", "src/m.wj"),
        ("src/t.wj", "use m::f_m\nfn main() { println(\"${f_m()}\") }\n", "src/m.wj"),
    ];
    for (script, text, file) in layouts {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "wj.toml", MANIFEST);
        write(d.path(), script, text);
        write(d.path(), file, &module("m"));
        let (ok, text) = wj(d.path(), &["build", "--no-cargo", "-o", "out", script]);
        assert!(!ok && text.contains("WJ0051"), "{script} -> {file}:\n{text}");
        let (ok, text) = wj(d.path(), &["check", script]);
        assert!(!ok && text.contains("WJ0051"), "{script} -> {file}:\n{text}");
    }
}
