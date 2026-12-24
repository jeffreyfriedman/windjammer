//! `use one::*` where another module of the package has a name of `one` too: the glob the program wrote decides, in the
//! main file and in a module, in both engines.

use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const ONE: &str = "pub struct Item { n: int }\n\npub const LIMIT: int = 10\n\npub fn get(n: int) -> int { n + 1 }\n\npub fn make() -> Item { Item { n: 3 } }\n\nfn hidden() -> int { 5 }\n\npub fn shown() -> int { hidden() }\n";
const TWO: &str = "pub struct Label { s: string }\n\npub const LIMIT: int = 70\n\npub fn get(n: int) -> int { n + 7 }\n\npub fn make() -> Label { Label { s: \"two\" } }\n\npub fn hidden() -> int { 6 }\n";

fn run(files: &[(&str, &str)]) -> Vec<(bool, String)> {
    let d = TempDir::new().expect("tempdir");
    std::fs::write(d.path().join("wj.toml"), "[package]\nname = \"globs\"\nversion = \"0.1.0\"\n").expect("write");
    for (name, text) in files {
        let at = d.path().join("src").join(name);
        std::fs::create_dir_all(at.parent().expect("parent")).expect("mkdir");
        std::fs::write(at, text).expect("write");
    }
    let engine = |engine| {
        let o = Command::new(WJ).args(["run", engine, "--no-lint", "src/main.wj"]).current_dir(d.path()).output().expect("wj");
        let out = String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.starts_with('✓')).map(|l| format!("{l}\n")).collect::<String>();
        (o.status.success(), if o.status.success() { out } else { format!("{engine}: {out}{}", String::from_utf8_lossy(&o.stderr)) })
    };
    vec![engine("--interpret"), engine("--compiled")]
}

fn both_print(files: &[(&str, &str)], want: &str) {
    for got in run(files) {
        assert_eq!(got, (true, want.to_string()));
    }
}

// Must-fail: let `name_what_the_lib_shares` return `body`, and the compiled run is refused: "`make` is ambiguous" (WJ0099).
#[test]
fn a_glob_in_main_decides_between_two_modules() {
    let main = r#"mod one
mod two
use one::*

fn main() {
    let it: Item = make()
    println("${get(1)} ${two::get(1)} ${LIMIT} ${two::LIMIT} ${it.n} ${two::make().s} ${shown()} ${two::hidden()}")
}
"#;
    // with a type of the same name in both modules the library leaves its globs out
    for two in [TWO.to_string(), TWO.replace("Label", "Item")] {
        both_print(&[("one.wj", ONE), ("two.wj", &two), ("main.wj", main)], "2 8 10 70 3 two 5 6\n");
    }
}

#[test]
fn what_main_declares_or_names_wins_over_its_glob() {
    let main = r#"mod one
mod two
use one::*
use two::LIMIT

fn get(n: int) -> int { n }

fn main() {
    println("${get(1)} ${one::get(1)} ${LIMIT} ${make().n}")
}
"#;
    both_print(&[("one.wj", ONE), ("two.wj", TWO), ("main.wj", main)], "1 2 70 3\n");
}

// Must-fail: write the glob as it stands (`use one::*;` in a module file), and the compiled run is refused (WJ0006).
#[test]
fn a_module_globs_the_module_beside_it() {
    let user = "use one::*\n\npub fn go(n: int) -> int { get(n) + make().n + LIMIT }\n";
    let deep = "use geo::flat::*\n\npub fn area() -> int { side() * 2 }\n";
    let main = r#"mod one
mod two
mod user
mod geo
mod deep

fn main() {
    println("${user::go(1)} ${two::get(1)} ${deep::area()} ${geo::round::twice()}")
}
"#;
    let files = [
        ("one.wj", ONE),
        ("two.wj", TWO),
        ("user.wj", user),
        ("deep.wj", deep),
        ("geo/mod.wj", "pub mod flat\npub mod round\n"),
        ("geo/flat.wj", "pub fn side() -> int { 4 }\n"),
        ("geo/round.wj", "use one::*\n\npub fn twice() -> int { get(4) }\n"),
        ("main.wj", main),
    ];
    both_print(&files, "15 8 8 5\n");
}

// Must-fail: count every word of a `use` line as imported, and `use b::get::x` keeps `use one::get;` out of the
// compiled main, where `get` is then ambiguous (WJ0099).
#[test]
fn a_path_through_a_module_of_the_same_name_imports_no_such_name() {
    let main = r#"mod one
mod two
mod b
use one::*
use b::get::x

fn main() {
    println("${get(1)} ${x()}")
}
"#;
    let files = [
        ("one.wj", ONE),
        ("two.wj", TWO),
        ("b/mod.wj", "pub mod get\n"),
        ("b/get.wj", "pub fn x() -> int { 40 }\n"),
        ("main.wj", main),
    ];
    both_print(&files, "2 40\n");
}

// `use one::*` in a nested module file, where the package has a top-level `one` and the file's parent has a child
// `one` too: both engines take the top-level module (the shared resolver looks in the file's own scope, then at the
// package root; the compiled build writes `crate::one`).
#[test]
fn a_top_level_module_wins_over_a_sibling_of_the_same_name() {
    let main = "mod one\nmod geo\n\nfn main() {\n    println(\"${geo::round::twice()} ${geo::one::get(0)}\")\n}\n";
    let files = [
        ("one.wj", ONE),
        ("geo/mod.wj", "pub mod one\npub mod round\n"),
        ("geo/one.wj", "pub fn get(n: int) -> int { n + 100 }\n"),
        (
            "geo/round.wj",
            "use one::*\n\npub fn twice() -> int { get(4) }\n",
        ),
        ("main.wj", main),
    ];
    both_print(&files, "5 100\n");
}
