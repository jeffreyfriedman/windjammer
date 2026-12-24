//! `use one as o`, `use vs as v` and `use std::math as m` name a whole module or crate: `o::f(..)` calls `one::f`. The compiled build used to
//! refuse such a call ("could not find a callee's signature", WJ0098) while the interpreter ran it.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(mode: &str, files: &[(&str, &str)]) -> String {
    let dir = TempDir::new().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let o = Command::new(WJ).args(["run", mode, "--allow", "ffi=vs", "src/main.wj"]).current_dir(dir.path().join("app")).output().unwrap();
    assert!(o.status.success(), "wj run {mode} failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // a compiled run also reports the modules it generated
    let out = String::from_utf8_lossy(&o.stdout);
    out.lines().filter(|l| !l.starts_with('✓')).map(|l| format!("{l}\n")).collect()
}

fn both_print(files: &[(&str, &str)], want: &str) {
    assert_eq!(run("--interpret", files), want, "interpreted");
    assert_eq!(run("--compiled", files), want, "compiled");
}

const APP: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n";

#[test]
fn a_module_called_through_its_alias() {
    both_print(
        &[
            ("app/wj.toml", APP),
            ("app/src/one.wj", r#"pub struct Item { pub name: string, pub n: int }
pub enum Kind { Big, Small }
pub const LIMIT: int = 9
pub fn make(name: string, n: int) -> Item { Item { name: name, n: n } }
pub fn label(it: Item) -> string { "${it.name}:${it.n}" }
pub fn bump(it: Item) { it.n = it.n + 1 }
pub fn total(items: Vec<Item>) -> int {
    let mut t = 0
    for i in items { t = t + i.n }
    t
}
pub fn kind(n: int) -> Kind { if n > 5 { Kind::Big } else { Kind::Small } }
pub fn show(k: Kind) -> string {
    match k {
        Kind::Big => "big",
        Kind::Small => "small",
    }
}
impl Item { pub fn double(self) -> int { self.n * 2 } }
"#),
            ("app/src/two.wj", r#"use one as o
pub fn both() -> string {
    let mut it = o::make("two", 4)
    o::bump(it)
    o::label(it)
}
"#),
            ("app/src/main.wj", r#"mod one
mod two
use one as o
use two as t
fn main() {
    let name = "a"
    let mut it = o::make(name, 3)
    println("${o::label(it)} ${name}")
    o::bump(it)
    println("${o::label(it)} ${it.double()}")
    let items = [o::make("x", 1), o::make("y", 2)]
    println("${o::total(items)} ${items.len()}")
    println("${o::show(o::kind(it.n))} ${o::show(o::kind(8))}")
    println("${t::both()} ${o::LIMIT}")
}
"#),
        ],
        "a:3 a\na:4 8\n3 2\nsmall big\ntwo:5 9\n",
    );
}

#[test]
fn two_aliased_modules_with_functions_of_one_name() {
    both_print(
        &[
            ("app/wj.toml", APP),
            ("app/src/one.wj", r#"pub fn make(n: u32) -> u32 { n + 1 }
pub fn name(s: string) -> string { "one ${s}" }
pub fn push(v: Vec<int>) { v.push(1) }
"#),
            ("app/src/two.wj", r#"pub fn make(n: i64) -> i64 { n + 2 }
pub fn name(s: string) -> int { s.len() }
pub fn push(v: Vec<int>) -> int { v.len() }
"#),
            ("app/src/main.wj", r#"mod one
mod two
use one as o
use two as t
fn main() {
    let a = o::make(1)
    let b = t::make(1)
    let w = "hey"
    println("${a} ${b} ${o::name(w)} ${t::name(w)} ${w}")
    let mut v: Vec<int> = [5]
    o::push(v)
    println("${t::push(v)} ${v.len()}")
    let f = t::make
    println("${f(4)}")
    let big: i64 = 5000000000
    println("${t::make(big)}")
}
"#),
        ],
        "2 3 one hey 3 hey\n2 2\n6\n5000000002\n",
    );
}

#[test]
fn two_aliased_modules_that_each_declare_a_pair() {
    both_print(
        &[
            ("app/wj.toml", APP),
            ("app/src/one.wj", r#"pub struct Pair { pub a: u32 }
pub fn make(n: u32) -> Pair { Pair { a: n } }
pub fn get(p: Pair) -> u32 { p.a }
"#),
            ("app/src/geo.wj", r#"pub struct Pair { pub a: int }
pub fn make_own(n: int) -> Pair { Pair { a: n } }
pub fn total(p: Pair) -> int { p.a + 1 }
"#),
            ("app/src/main.wj", r#"mod one
mod geo
use one as o
use geo as g
use one::Pair
fn main() {
    let p = Pair { a: 7 }
    let q = g::make_own(3)
    let r = o::Pair { a: 1 }
    let s = g::Pair { a: 5000000000 }
    println("${o::get(p)} ${q.a} ${g::total(q)} ${o::get(r)} ${g::total(s)}")
}
"#),
        ],
        "7 3 4 1 5000000001\n",
    );
}

#[test]
fn a_rust_crate_called_through_its_alias() {
    let app = format!("{APP}\n[dependencies]\nvs = {{ path = \"../vs\" }}\n");
    both_print(
        &[
            ("app/wj.toml", &app),
            ("vs/Cargo.toml", "[package]\nname = \"vs\"\nversion = \"0.3.0\"\nedition = \"2021\"\n"),
            ("vs/src/lib.rs", r#"pub fn shout(s: &str) -> String { s.to_uppercase() }
pub fn add_all(v: &[i64]) -> i64 { v.iter().sum() }
pub fn eat(s: String) -> usize { s.len() }
"#),
            ("app/src/main.wj", r#"use vs as v
fn main() {
    let word = "Hey"
    println("${v::shout(word)} ${word}")
    let nums: Vec<int> = [1, 2]
    println("${v::add_all(nums)} ${nums.len()}")
    println("${v::eat(word)}")
}
"#),
        ],
        "HEY Hey\n3 2\n3\n",
    );
}

/// Text lent and used again, lists, numbers and a `Result`, beside a module of the program that is itself named `math`.
#[test]
fn a_std_module_called_through_its_alias() {
    both_print(
        &[
            ("app/wj.toml", APP),
            ("app/src/math.wj", r#"use std::math as m
pub fn sqrt(n: int) -> string { "own ${n}" }
pub fn root(x: float) -> float { m::sqrt(x) }
"#),
            ("app/src/main.wj", r#"mod math
use std::math as m
use std::strings as text
use std::fs as disk
fn main() {
    let t = "Hey you"
    println("${m::sqrt(16.0)} ${math::sqrt(3)} ${math::root(9.0)}")
    println("${text::to_upper(t)} ${text::contains(t, "ey")} ${text::replace(t, "Hey", "Oh")} ${t}")
    let parts = text::split(t, " ")
    println("${parts.len()} ${text::join(parts, "-")}")
    let name = "nope.txt"
    match disk::read_to_string(name) { Ok(x) => println(x), Err(e) => println("no ${name}") }
    let up = |x: string| text::to_upper(x)
    println("${up("b")}")
}
"#),
        ],
        "4 own 3 3\nHEY YOU true Oh you Hey you\n2 Hey-you\nno nope.txt\nB\n",
    );
}

#[test]
fn a_std_function_under_another_name() {
    let main = "use std::strings::to_upper as up\nuse std::math::sqrt as root\nfn main() { let t = \"a\" println(\"${up(t)} ${t} ${root(4.0)}\") }\n";
    both_print(&[("app/wj.toml", APP), ("app/src/main.wj", main)], "A a 2\n");
}
