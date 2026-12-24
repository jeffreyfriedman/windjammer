//! `main.wj` is the root of its program: `a::f`, `crate::a::f` and `use crate::a::T` name one module `a`. The compiled build
//! used to point every `crate::` of `main.wj` at the package library's second copy of `a`, so a correct program mixed two
//! types of one name (WJ0003), and `mod a` with `use a` defined `a` twice (WJ0099). The interpreter ran them all.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(mode: &str, files: &[(&str, &str)]) -> String {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("wj.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
    for (path, src) in files {
        let path = dir.path().join("src").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, src).unwrap();
    }
    let o = Command::new(WJ).args(["run", mode, "src/main.wj"]).current_dir(dir.path()).output().unwrap();
    assert!(o.status.success(), "wj run {mode} failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // a compiled run also reports the modules it generated
    let out = String::from_utf8_lossy(&o.stdout);
    out.lines().filter(|l| !l.starts_with('✓')).map(|l| format!("{l}\n")).collect()
}

/// `main` beside the modules `a` (takes a `b::Pair`) and `b` (declares and makes one).
fn both_print(main: &str, want: &str) {
    let files = [
        ("a.wj", "use crate::b::Pair\npub fn take(p: Pair) -> int { p.a }\n"),
        ("b.wj", "pub struct Pair { pub a: int }\npub fn make() -> Pair { Pair { a: 3 } }\n"),
        ("main.wj", main),
    ];
    assert_eq!(run("--interpret", &files), want, "interpreted");
    assert_eq!(run("--compiled", &files), want, "compiled");
}

#[test]
fn a_crate_path_and_a_plain_path_name_one_module() {
    both_print(
        r#"mod a
mod b
use crate::b::Pair
struct Cfg { n: int }
impl Cfg { fn up(self) -> int { crate::b::make().a + self.n } }
fn helper() -> int { 2 }
fn main() {
    let p = Pair { a: 4 }
    println("${a::take(p)} ${crate::a::take(crate::b::make())} ${a::take(b::make())}")
    println("${Cfg { n: 1 }.up()} ${crate::helper()} crate::b")
}
"#,
        "4 3 3\n4 2 crate::b\n",
    );
}

#[test]
fn a_module_main_does_not_declare_is_found_by_its_crate_path() {
    both_print("mod a\nfn main() { println(\"${a::take(crate::b::make())} ${crate::a::take(b::make())}\") }\n", "3 3\n");
    both_print("use a\nuse crate::b\nfn main() { println(\"${a::take(b::make())}\") }\n", "3\n");
}

#[test]
fn importing_a_module_the_file_declares_says_nothing_more() {
    both_print(
        r#"mod a
mod b
use a
use crate::b
use b as bee
fn main() { println("${a::take(b::make())} ${bee::make().a}") }
"#,
        "3 3\n",
    );
    both_print("mod a\nmod b\nuse crate::{a, b}\nfn main() { println(\"${a::take(b::make())}\") }\n", "3\n");
}

#[test]
fn a_nested_module_is_one_module_too() {
    let files = [
        ("a/mod.wj", "pub mod geo\nuse geo\npub fn t() -> int { geo::total(geo::Pair { a: 1 }) }\n"),
        ("a/geo.wj", "pub struct Pair { pub a: int }\npub fn total(p: Pair) -> int { p.a + 1 }\n"),
        ("main.wj", "mod a\nuse crate::a::geo\nfn main() {\n    let u = crate::a::geo::Pair { a: 6 }\n    println(\"${geo::total(u)} ${a::t()}\")\n}\n"),
    ];
    for mode in ["--interpret", "--compiled"] {
        assert_eq!(run(mode, &files), "7 2\n", "{mode}");
    }
}

/// Every import of all of a module is one import, however the module is written.
#[test]
fn all_of_a_module_by_its_crate_path() {
    let main = |import: &str| format!("mod a\nmod b\n{import}\nfn main() {{ let p = Pair {{ a: 3 }} println(\"${{a::take(p)}} ${{make().a}}\") }}\n");
    for import in ["use crate::b::*", "use b::*"] {
        both_print(&main(import), "3 3\n");
    }
}

/// ... also for a name that another module has too.
#[test]
fn all_of_a_module_by_its_crate_path_beside_a_shared_name() {
    let c = "pub fn make() -> int { 9 }\n";
    let main = "mod b\nmod c\nuse crate::b::*\nfn main() { let p: Pair = make() println(\"${p.a} ${c::make()}\") }\n";
    let files = [("b.wj", "pub struct Pair { pub a: int }\npub fn make() -> Pair { Pair { a: 3 } }\n"), ("c.wj", c), ("main.wj", main)];
    assert_eq!(run("--interpret", &files), "3 9\n", "interpreted");
    assert_eq!(run("--compiled", &files), "3 9\n", "compiled");
}
