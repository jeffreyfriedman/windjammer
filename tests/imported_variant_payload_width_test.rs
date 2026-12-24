//! `use crate::m::Shape::*` (or `::{Sq, Dot}`, or `::Sq as Square`), then `let s = Sq(4)`: the payload has the declared
//! type `int`. The compiled build gave the literal the default width (`4_i32`) and refused the program (WJ0003), while
//! `Shape::Sq(4)` worked.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(mode: &str, files: &[(&str, &str)]) -> String {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("wj.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
    for (path, text) in files {
        fs::write(dir.path().join("src").join(path), text).unwrap();
    }
    let o = Command::new(WJ).args(["run", mode, "src/main.wj"]).current_dir(dir.path()).output().unwrap();
    assert!(o.status.success(), "wj run {mode} failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // a compiled run also reports the modules it generated
    let out = String::from_utf8_lossy(&o.stdout);
    out.lines().filter(|l| !l.starts_with('✓')).map(|l| format!("{l}\n")).collect()
}

fn both_print(files: &[(&str, &str)], want: &str) {
    assert_eq!(run("--interpret", files), want, "interpreted");
    assert_eq!(run("--compiled", files), want, "compiled");
}

const SHAPES: &str = r#"pub enum Shape { Sq(int), Rect(int, u8), Real(f32), Dot }
pub fn area(s: Shape) -> int {
    match s {
        Shape::Sq(n) => n * n,
        Shape::Rect(a, b) => a * (b as int),
        Shape::Real(x) => if x > 2.0 { 1 } else { 0 },
        Shape::Dot => 0,
    }
}
"#;

#[test]
fn a_variant_of_an_enum_imported_whole_or_by_name() {
    let other = r#"use crate::m::Shape::{Sq, Rect}
use crate::m::Shape
pub fn made() -> Shape {
    let r = Rect(7, 2)
    r
}
pub fn two() -> Shape { let s = Sq(2) s }
"#;
    let main = r#"mod m
mod other
use crate::m::Shape::*
use crate::m::Shape::Sq as Square
fn main() {
    let s = Sq(4)
    println("${m::area(s)}")
    let n = 5
    let t = Square(n)
    println("${m::area(t)} ${n}")
    let r = Rect(3, 9)
    println("${m::area(r)} ${m::area(Dot)}")
    let x = Real(2.5)
    println("${m::area(x)}")
    println("${m::area(other::made())} ${m::area(other::two())}")
    let big = Sq(3000000000)
    println("${m::area(big)}")
    match Sq(6) { Sq(k) => println("${k + 3000000000}"), _ => println("no") }
}
"#;
    both_print(&[("m.wj", SHAPES), ("other.wj", other), ("main.wj", main)], "16\n25 5\n27 0\n1\n14 4\n9000000000000000000\n3000000006\n");
}

/// Two enums with a `Sq` of different payloads: each file's import says which one its `Sq` is.
#[test]
fn the_import_says_which_enum() {
    let small = "pub enum Tile { Sq(u8), Gap }\npub fn width(t: Tile) -> u8 { match t { Tile::Sq(n) => n, Tile::Gap => 0 } }\n";
    let b = "use crate::small::Tile::*\npub fn one() -> u8 { let t = Sq(7) crate::small::width(t) }\n";
    let main = "mod m\nmod small\nmod b\nuse crate::m::Shape::Sq\nfn main() { let s = Sq(3000000000) println(\"${m::area(s) / 3000000000} ${b::one()}\") }\n";
    both_print(&[("m.wj", SHAPES), ("small.wj", small), ("b.wj", b), ("main.wj", main)], "3000000000 7\n");
}
