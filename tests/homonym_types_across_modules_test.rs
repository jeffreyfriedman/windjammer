//! Two modules of a program each declare a `Pair`. A declaration read from another module (a function's result, a field, a
//! method's result) means its own module's `Pair`, and the bare name in a file is the one the file imports. The compiled
//! build used to take every bare `Pair` for one of the two and refused correct programs (WJ0003); the interpreter ran them.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(mode: &str, files: &[(&str, &str)]) -> String {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("wj.toml"), "[package]\nname = \"pairs\"\nversion = \"0.1.0\"\n").unwrap();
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

fn both_print(files: &[(&str, &str)], want: &str) {
    assert_eq!(run("--interpret", files), want, "interpreted");
    assert_eq!(run("--compiled", files), want, "compiled");
}

#[test]
fn the_reported_program_a_literal_beside_another_modules_result() {
    both_print(
        &[
            ("one.wj", r#"pub struct Pair { pub a: u32 }
pub fn make(n: u32) -> Pair { Pair { a: n } }
pub fn get(p: Pair) -> u32 { p.a }
"#),
            ("geo.wj", r#"pub struct Pair { pub a: int }
pub fn make_own(n: int) -> Pair { Pair { a: n } }
pub fn total(p: Pair) -> int { p.a + 1 }
"#),
            ("main.wj", r#"mod one
mod geo
use one::Pair
fn main() {
    let p = Pair { a: 7 }
    let q = geo::make_own(3)
    println("${one::get(p)} ${q.a} ${geo::total(q)}")
}
"#),
        ],
        "7 3 4\n",
    );
}

#[test]
fn a_result_a_field_and_a_method_keep_their_modules_type() {
    both_print(
        &[
            ("one.wj", r#"pub struct Pair { pub a: u32, pub name: string }
pub fn make(n: u32) -> Pair { Pair { a: n, name: "one" } }
pub fn get(p: Pair) -> u32 { p.a }
"#),
            ("geo.wj", r#"pub struct Pair { pub a: int, pub name: int }
pub struct Holder { pub p: Pair, pub all: Vec<Pair> }
impl Pair {
    pub fn next(self) -> Pair { Pair { a: self.a + 1, name: self.name } }
}
pub fn make_own(n: int) -> Pair { Pair { a: n, name: 9 } }
pub fn maybe(n: int) -> Option<Pair> { if n > 0 { Some(make_own(n)) } else { None } }
pub fn many(n: int) -> Vec<Pair> { [make_own(n), Pair { a: 1, name: 2 }] }
pub fn hold(n: int) -> Holder { Holder { p: make_own(n), all: many(n) } }
pub fn total(p: Pair) -> int { p.a + p.name }
"#),
            ("user.wj", r#"use one::Pair
use geo::Pair as G
pub fn mix(p: Pair, g: G) -> int { p.a as int + g.a }
pub fn fresh() -> Pair { Pair { a: 5, name: "u" } }
pub fn big() -> G { G { a: 6, name: 7 } }
"#),
            ("main.wj", r#"mod one
mod geo
mod user
use one::Pair
use geo::hold
fn main() {
    let p = Pair { a: 7, name: "p" }
    let q = geo::make_own(3)
    let sum = q.a + q.name
    println("${sum} ${q.a + 1} ${p.a + 1} ${p.name}")
    if let Some(m) = geo::maybe(4) { println("${m.a + 1}") }
    for x in geo::many(5) { println("${x.a * 2}") }
    let h = hold(6)
    println("${h.p.a + 1} ${h.all[1].name + 1} ${h.p.next().a + 1}")
    let f = user::fresh()
    let b = user::big()
    println("${f.a + 1} ${b.a + 1} ${f.name} ${user::mix(f, b)}")
    println("${one::get(p)} ${geo::total(q)}")
}
"#),
        ],
        "12 4 8 p\n5\n10\n2\n7 3 8\n6 7 u 11\n7 12\n",
    );
}

#[test]
fn nested_modules_and_a_module_import() {
    both_print(
        &[
            ("a/mod.wj", "pub mod one\npub mod geo\n"),
            ("a/one.wj", "pub struct Pair { pub a: u32 }\npub fn get(p: Pair) -> u32 { p.a }\n"),
            ("a/geo.wj", "pub struct Pair { pub a: int }\npub fn make_own(n: int) -> Pair { Pair { a: n } }\n"),
            ("main.wj", r#"mod a
use a::geo
use a::one::Pair
fn main() {
    let p = Pair { a: 7 }
    let q = geo::make_own(3)
    println("${q.a + 1} ${p.a + 1} ${a::one::get(p)}")
}
"#),
        ],
        "4 8 7\n",
    );
}

#[test]
fn text_and_number_fields_of_one_name_are_copied_by_their_own_type() {
    both_print(
        &[
            ("one.wj", r#"pub struct Pair { pub a: string, pub n: int }
pub fn make(s: string) -> Pair { Pair { a: s, n: 1 } }
pub fn many() -> Vec<Pair> { [make("x"), make("y")] }
"#),
            ("geo.wj", r#"pub struct Pair { pub a: int, pub n: string }
pub struct Holder { pub p: Pair, pub all: Vec<Pair> }
pub fn make_own(n: int) -> Pair { Pair { a: n, n: "geo" } }
pub fn hold() -> Holder { Holder { p: make_own(4), all: [make_own(5), make_own(6)] } }
impl Pair {
    pub fn label(self) -> string { self.n }
}
"#),
            ("main.wj", r#"mod one
mod geo
use one::Pair
fn first(xs: Vec<Pair>) -> string { xs[0].a }
fn main() {
    let q = geo::make_own(3)
    let s = q.n
    let t = q.n
    let mut names: Vec<string> = []
    for p in geo::hold().all { names.push(p.n) }
    let h = geo::hold()
    names.push(h.all[1].n)
    names.push(h.p.n)
    names.push(h.p.label())
    let o = one::make("o")
    let k = o.a
    let mine = Pair { a: "mine", n: 2 }
    println("${s} ${t} ${names.join(",")} ${k} ${o.a} ${o.n + 1} ${first(one::many())} ${mine.a} ${mine.n + q.a}")
}
"#),
        ],
        "geo geo geo,geo,geo,geo,geo o o 2 x mine 5\n",
    );
}

#[test]
fn both_types_in_one_signature_enum_and_loop() {
    both_print(
        &[
            ("one.wj", r#"pub struct Pair { pub a: string, pub n: int }
pub fn make(s: string) -> Pair { Pair { a: s, n: 1 } }
pub fn many() -> Vec<Pair> { [make("x"), make("y")] }
"#),
            ("geo.wj", r#"pub struct Pair { pub a: int, pub n: string }
pub struct Holder { pub p: Pair, pub all: Vec<Pair> }
pub fn make_own(n: int) -> Pair { Pair { a: n, n: "geo" } }
pub fn hold() -> Holder { Holder { p: make_own(4), all: [make_own(5), make_own(6)] } }
impl Pair {
    pub fn label(self) -> string { self.n }
}
"#),
            ("main.wj", r#"mod one
mod geo
use geo::Pair
enum Shape { Dot(Pair), Line(one::Pair, one::Pair), Empty }
fn text(s: Shape) -> string {
    match s {
        Shape::Dot(p) => "${p.a + 1}${p.n}",
        Shape::Line(a, b) => "${a.a}${b.n + 1}",
        Shape::Empty => "-",
    }
}
fn swap(p: Pair, q: one::Pair) -> (Pair, one::Pair) { (Pair { a: p.a + q.n, n: q.a }, one::Pair { a: p.n, n: 3 }) }
fn main() {
    let (x, y) = swap(geo::make_own(3), one::make("o"))
    println("${x.a + 1} ${x.n} ${y.a} ${y.n + 1}")
    println("${text(Shape::Dot(x))} ${text(Shape::Line(y, one::make("k")))} ${text(Shape::Empty)}")
    let mut best = one::make("b")
    for p in one::many() { if p.n > 0 { best = p } }
    println("${best.a} ${best.n * 2}")
    let o: Option<one::Pair> = Some(one::make("z"))
    if let Some(p) = o { println("${p.a} ${p.n + 5}") }
}
"#),
        ],
        "5 o geo 4\n5o geo2 -\ny 2\nz 6\n",
    );
}

#[test]
fn a_type_written_through_an_imported_module() {
    both_print(
        &[
            ("a/mod.wj", r#"pub mod geo
"#),
            ("a/geo.wj", r#"pub struct Pair { pub a: int }
pub enum Kind { Num(int), Off }
pub fn total(p: Pair) -> int { p.a + 1 }
pub fn show(k: Kind) -> int { match k { Kind::Num(n) => n, Kind::Off => 0 } }
"#),
            ("one.wj", r#"pub struct Pair { pub a: u32 }
pub enum Kind { Num(u32), Off }
pub fn get(p: Pair) -> u32 { p.a }
pub fn show(k: Kind) -> u32 { match k { Kind::Num(n) => n, Kind::Off => 0 } }
"#),
            ("main.wj", r#"mod a
mod one
use a::geo
use one::Pair
use one::Kind
fn pick(k: geo::Kind) -> int {
    match k {
        geo::Kind::Num(n) => n,
        geo::Kind::Off => 0,
    }
}
fn width(p: geo::Pair) -> int { p.a }
fn main() {
    let s = geo::Pair { a: 5000000000 }
    let t: geo::Pair = geo::Pair { a: 2 }
    let u = geo::Pair { a: 6000000000 }
    let mine = Pair { a: 1 }
    println("${width(s)} ${width(t)} ${geo::total(u)} ${one::get(mine)}")
    println("${pick(geo::Kind::Num(7000000000))} ${pick(geo::Kind::Off)}")
    let small = Kind::Num(4)
    println("${one::show(small)} ${geo::show(geo::Kind::Num(8000000000))}")
}
"#),
        ],
        "5000000000 2 6000000001 1\n7000000000 0\n4 8000000000\n",
    );
}

#[test]
fn a_type_written_through_the_alias_of_a_module() {
    both_print(
        &[
            ("geo.wj", r#"pub struct Pair { pub a: int }
pub enum Kind { Num(int), Off }
pub fn total(p: Pair) -> int { p.a + 1 }
pub fn show(k: Kind) -> int { match k { Kind::Num(n) => n, Kind::Off => 0 } }
impl Pair {
    pub fn new(n: int) -> Pair { Pair { a: n } }
    pub fn next(self) -> Pair { Pair { a: self.a + 1 } }
}
"#),
            ("one.wj", r#"pub struct Pair { pub a: u32 }
pub enum Kind { Num(u32), Off }
pub fn get(p: Pair) -> u32 { p.a }
pub fn show(k: Kind) -> u32 { match k { Kind::Num(n) => n, Kind::Off => 0 } }
impl Pair {
    pub fn next(self) -> Pair { Pair { a: self.a + 2 } }
}
"#),
            ("main.wj", r#"mod geo
mod one
use geo as g
use one::Pair
struct Both { left: Pair, right: g::Pair }
fn width(p: g::Pair) -> int { p.a }
fn code(k: g::Kind) -> int {
    match k {
        g::Kind::Num(n) => n,
        g::Kind::Off => 0,
    }
}
fn main() {
    let s = g::Pair { a: 5000000000 }
    let t: g::Pair = g::Pair { a: 2 }
    println("${width(s)} ${width(t)} ${t.next().a}")
    let b = Both { left: Pair { a: 1 }, right: g::Pair { a: 6000000000 } }
    println("${b.left.next().a} ${b.right.next().a}")
    println("${code(g::Kind::Num(7000000000))} ${code(g::Kind::Off)}")
    let mut all: Vec<g::Pair> = []
    all.push(g::Pair { a: 8000000000 })
    all.push(t)
    let mut sum = 0
    for p in all { sum = sum + p.next().a }
    println("${sum}")
}
"#),
        ],
        "5000000000 2 3\n3 6000000001\n7000000000 0\n8000000004\n",
    );
}

#[test]
fn mod_blocks_of_one_file_each_with_a_pair() {
    both_print(
        &[
            ("other.wj", r#"pub fn z() -> int { 1 }
"#),
            ("main.wj", r#"mod other
mod wide {
    pub struct Pair { pub a: int }
    pub enum Kind { Num(int), Off }
    pub fn total(p: Pair) -> int { p.a + 1 }
    pub fn own() -> int { let p = Pair { a: 5000000000 } total(p) }
}
mod narrow {
    pub struct Pair { pub a: u32 }
    pub enum Kind { Num(u32), Off }
    pub fn total(p: Pair) -> u32 { p.a + 1 }
    pub fn both() -> int { let p = super::wide::Pair { a: 6000000000 } super::wide::total(p) }
}

use narrow::Pair
fn read(k: wide::Kind) -> int { match k { wide::Kind::Num(n) => n, wide::Kind::Off => 0 } }
fn main() {
    println("${wide::own()} ${narrow::both()}")
    let a = Pair { a: 4 }
    let b = wide::Pair { a: 7000000000 }
    println("${narrow::total(a)} ${wide::total(b)} ${read(wide::Kind::Num(8000000000))}")
}
"#),
        ],
        "5000000001 6000000001\n5 7000000001 8000000000\n",
    );
}

#[test]
fn mod_blocks_of_a_program_of_one_file() {
    both_print(
        &[
            ("main.wj", r#"mod wide {
    pub struct Pair { pub a: int }
    pub enum Kind { Num(int), Off }
    pub fn total(p: Pair) -> int { p.a + 1 }
    pub fn own() -> int { let p = Pair { a: 5000000000 } total(p) }
}
mod narrow {
    pub struct Pair { pub a: u32 }
    pub enum Kind { Num(u32), Off }
    pub fn total(p: Pair) -> u32 { p.a + 1 }
    pub fn both() -> int { let p = super::wide::Pair { a: 6000000000 } super::wide::total(p) }
}

use narrow::Pair
fn read(k: wide::Kind) -> int { match k { wide::Kind::Num(n) => n, wide::Kind::Off => 0 } }
fn main() {
    println("${wide::own()} ${narrow::both()}")
    let a = Pair { a: 4 }
    let b = wide::Pair { a: 7000000000 }
    println("${narrow::total(a)} ${wide::total(b)} ${read(wide::Kind::Num(8000000000))}")
}
"#),
        ],
        "5000000001 6000000001\n5 7000000001 8000000000\n",
    );
}
