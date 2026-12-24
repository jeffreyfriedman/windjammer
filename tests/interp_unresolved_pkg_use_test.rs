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

//! t-39067c: `use <pkg>::nothing::X`, where `<pkg>` is the package's own crate name (or a declared dependency
//! package) and `nothing::X` does not exist in it, is a hard E0432 at the `use` under `wj test --interpret`.
//! Before, the unresolved path silently became a std/builtin path and evaluated as a function value (the
//! wrong-value family of an imported const that became a fn, so `while i < N` never ended).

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

/// Package `cardgame` (a `main.wj` makes the interpreter load the whole source tree) with `deck.wj` (`LIMIT = 7`) and a test file that begins with `use_line`.
fn project(use_line: &str, body: &str) -> TempDir {
    let d = TempDir::new().unwrap();
    write(d.path(), "wj.toml", "[package]\nname = \"cardgame\"\nversion = \"0.1.0\"\n");
    write(d.path(), "src/deck.wj", "pub const LIMIT: int = 7\n\npub fn draw() -> int {\n    3\n}\n\npub struct Card {\n    pub rank: int,\n}\n");
    write(d.path(), "src/main.wj", "fn main() {\n}\n");
    write(d.path(), "src/game_test.wj", &format!("{use_line}\n\n@test\nfn test_body() {{\n{body}\n}}\n"));
    d
}

fn run(d: &Path) -> (Output, String) {
    let o = Command::new(WJ).args(["test", "--interpret"]).current_dir(d).output().unwrap();
    let s = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    (o, s)
}

// no loop on the value: with the bug it is a function value (`while i < N` would never end)
const BODY: &str = "    println(\"BODY_RAN\")\n    assert_eq(LIMIT_X, 7)";

fn assert_e0432(use_line: &str, body: &str, path: &str) {
    let d = project(use_line, body);
    let (o, s) = run(d.path());
    assert!(!o.status.success(), "{s}");
    assert!(s.contains("E0432"), "{s}");
    assert!(s.contains("unresolved import"), "{s}");
    assert!(s.contains(path), "{s}");
    assert!(!s.contains("BODY_RAN"), "the test body must not run: {s}");
}

#[test]
fn own_crate_use_of_missing_module_is_e0432() {
    assert_e0432("use cardgame::nothing::LIMIT_X", BODY, "cardgame::nothing::LIMIT_X");
}

#[test]
fn own_crate_use_of_missing_item_in_existing_module_is_e0432() {
    assert_e0432("use cardgame::deck::LIMIT_X", BODY, "cardgame::deck::LIMIT_X");
}

#[test]
fn own_crate_braced_use_with_one_missing_member_is_e0432() {
    assert_e0432("use cardgame::{deck, nothing}", "    println(\"BODY_RAN\")", "cardgame::nothing");
}

#[test]
fn own_crate_glob_use_of_missing_module_is_e0432() {
    assert_e0432("use cardgame::nothing::*", "    println(\"BODY_RAN\")", "cardgame::nothing");
}

#[test]
fn glob_use_of_a_missing_module_inside_a_module_is_e0432() {
    assert_e0432("use cardgame::deck::nothing::*", "    println(\"BODY_RAN\")", "cardgame::deck::nothing");
    assert_e0432("use crate::deck::nothing::*", "    println(\"BODY_RAN\")", "crate::deck::nothing");
}

#[test]
fn unused_unresolved_own_crate_use_is_still_e0432() {
    assert_e0432("use cardgame::nothing::LIMIT_X", "    println(\"BODY_RAN\")", "cardgame::nothing::LIMIT_X");
}

#[test]
fn own_crate_use_of_const_gives_its_value() {
    let d = project("use cardgame::deck::LIMIT", "    let mut i = 0\n    while i < LIMIT {\n        i = i + 1\n    }\n    assert_eq(i, 7)");
    let (o, s) = run(d.path());
    assert!(o.status.success(), "{s}");
    assert!(s.contains("1 passed; 0 failed"), "{s}");
}

#[test]
fn own_crate_use_of_fn_and_struct_still_resolves() {
    let d = project("use cardgame::deck::{draw, Card}", "    let c = Card { rank: draw() }\n    assert_eq(c.rank, 3)");
    let (o, s) = run(d.path());
    assert!(o.status.success(), "{s}");
    assert!(s.contains("1 passed; 0 failed"), "{s}");
}

#[test]
fn std_path_use_still_works() {
    let d = project("use std::collections::HashMap", "    let mut m: HashMap<int, int> = HashMap::new()\n    m.insert(1, 2)\n    assert_eq(m.len(), 1)");
    let (o, s) = run(d.path());
    assert!(o.status.success(), "{s}");
    assert!(s.contains("1 passed; 0 failed"), "{s}");
}

/// Package `cardgame` whose `deck.wj` holds `LIMIT`; `lib_wj` adds a `src/lib.wj` (none: a root-less package).
fn rootless_project(lib_wj: Option<&str>) -> TempDir {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "wj.toml",
        "[package]\nname = \"cardgame\"\nversion = \"0.1.0\"\n",
    );
    write(d.path(), "src/deck.wj", "pub const LIMIT: i32 = 7\n");
    if let Some(lib) = lib_wj {
        write(d.path(), "src/lib.wj", lib);
    }
    write(d.path(), "src/game_test.wj", "use cardgame::deck::LIMIT\n\n@test\nfn test_limit() {\n    println(\"BODY_RAN\")\n    assert_eq(LIMIT, 7, \"limit\")\n}\n");
    d
}

#[test]
fn rootless_package_use_of_own_module_is_e0432() {
    let d = rootless_project(None);
    let (o, s) = run(d.path());
    assert!(!o.status.success(), "{s}");
    assert!(
        s.contains("unresolved import `cardgame::deck::LIMIT` (E0432)"),
        "{s}"
    );
    assert!(!s.contains("BODY_RAN"), "the test body must not run: {s}");
}

#[test]
fn lib_wj_package_use_of_own_module_resolves() {
    let d = rootless_project(Some("pub mod deck\n"));
    let (o, s) = run(d.path());
    assert!(o.status.success(), "{s}");
    assert!(s.contains("1 passed; 0 failed"), "{s}");
}

/// `app` with `deck.wj` and a dependency `shapes`; `main` is its `main.wj`, `sub` its `sub.wj`. What `wj run
/// --interpret` prints.
fn printed(main: &str, sub: &str) -> String {
    let d = TempDir::new().unwrap();
    write(d.path(), "shapes/wj.toml", "[package]\nname = \"shapes\"\nversion = \"0.1.0\"\n\n[lib]\n");
    write(d.path(), "shapes/src/mod.wj", "pub mod round\n");
    write(d.path(), "shapes/src/round.wj", "pub const R: int = 9\n");
    write(d.path(), "app/wj.toml", "[package]\nname = \"cardgame\"\nversion = \"0.1.0\"\n\n[dependencies]\nshapes = { path = \"../shapes\" }\n");
    write(d.path(), "app/src/deck.wj", "pub use std::collections::HashMap\n\npub fn draw() -> int {\n    3\n}\n\npub struct Card {\n    pub rank: int,\n}\n\npub enum Suit {\n    Red,\n    Black,\n    Joker(int),\n}\n");
    write(d.path(), "app/src/sub.wj", sub);
    write(d.path(), "app/src/main.wj", &format!("mod deck\nmod sub\n{main}"));
    let o = Command::new(WJ).args(["run", "--interpret", "--no-lint", "src/main.wj"]).current_dir(d.path().join("app")).output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

const NO_SUB: &str = "pub fn f() -> int {\n    0\n}\n";

/// A glob over the package's own name, written in its root: the name must not be looked up through that same glob.
#[test]
fn own_crate_glob_in_the_root_module_resolves() {
    let out = printed("use cardgame::deck::*\n\nfn main() {\n    let c = Card { rank: draw() }\n    println(\"rank ${c.rank}\")\n}\n", NO_SUB);
    assert!(out.starts_with("rank 3\n"), "{out}");
    let unused = printed("use cardgame::deck::*\n\nfn main() {\n    println(\"direct ${deck::draw()}\")\n}\n", NO_SUB);
    assert!(unused.starts_with("direct 3\n"), "{unused}");
}

/// A glob of a std module may hold any name; the names of the package and its dependencies are still theirs.
#[test]
fn a_std_glob_does_not_take_a_package_name() {
    let sub = "use std::collections::*\nuse shapes::round::R\n\npub fn f() -> int {\n    let mut m: HashMap<int, int> = HashMap::new()\n    m.insert(1, R)\n    m.len() as int + R\n}\n";
    let out = printed("use std::collections::*\nuse cardgame::deck::draw\n\nfn main() {\n    println(\"${draw()} ${sub::f()}\")\n}\n", sub);
    assert!(out.starts_with("3 10\n"), "{out}");
}

#[test]
fn an_enum_glob_brings_in_its_variants() {
    for path in ["crate::deck::Suit", "cardgame::deck::Suit", "deck::Suit"] {
        let main = format!("use {path}\nuse {path}::*\n\nfn main() {{\n    for s in [Red, Black, Joker(5)] {{\n        match s {{\n            Red => println(\"red\"),\n            Suit::Black => println(\"black\"),\n            Joker(n) => println(\"joker ${{n}}\"),\n        }}\n    }}\n}}\n");
        let out = printed(&main, NO_SUB);
        assert!(out.starts_with("red\nblack\njoker 5\n"), "{path}: {out}");
    }
}

/// A std item the package re-exports is found through the package.
#[test]
fn a_std_item_re_exported_by_the_package_resolves() {
    let out = printed("use cardgame::deck::HashMap\n\nfn main() {\n    let mut m: HashMap<int, int> = HashMap::new()\n    m.insert(1, 2)\n    println(\"size ${m.len()}\")\n}\n", NO_SUB);
    assert!(out.starts_with("size 1\n"), "{out}");
}

/// A test file is not covered by the import check `wj run` starts with, so the interpreter itself refuses these.
#[test]
fn a_dependency_use_that_dead_ends_is_e0432() {
    for (line, path) in [
        ("use shapes::square::S", "shapes::square::S"),
        ("use shapes::square::*", "shapes::square"),
        ("use std::collections::*\nuse shapes::square::S", "shapes::square::S"),
    ] {
        let d = project(line, "    println(\"BODY_RAN\")");
        write(d.path(), "shapes/wj.toml", "[package]\nname = \"shapes\"\nversion = \"0.1.0\"\n\n[lib]\n");
        write(d.path(), "shapes/src/mod.wj", "pub const SIDES: int = 0\n");
        write(d.path(), "wj.toml", "[package]\nname = \"cardgame\"\nversion = \"0.1.0\"\n\n[dependencies]\nshapes = { path = \"shapes\" }\n");
        let (o, s) = run(d.path());
        assert!(!o.status.success() && s.contains(&format!("unresolved import `{path}` (E0432)")), "{line}: {s}");
        assert!(!s.contains("BODY_RAN"), "{line}: the test body must not run: {s}");
    }
}
