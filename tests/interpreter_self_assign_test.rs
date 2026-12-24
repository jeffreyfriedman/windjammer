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
    feature = "integration_tests",
))]

//! `self = value` in a method changes the caller's value, as `self.field = value` does: the interpreter's two engines
//! print what the compiled program prints. A method that gives its receiver away (returns it, or stores it in a value
//! or a collection) owns it, so its writes stay in its own copy.

use std::fs;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const TYPES: &str = r#"struct Num { n: int }
struct Person { age: int, name: string }
struct Holder { person: Person }
struct Team { lead: Person, members: Vec<Person>, grid: Vec<Vec<Num>> }
struct Slot<T> { value: T, writes: int }
enum Light { Red, Green }
enum Phase { Idle, Running(int) }
trait Reset { fn reset(&mut self) }
trait Archive { fn archive(&mut self, out: Vec<Person>) }
fn read(p: Person) -> int { p.age }
fn wrap(p: Person) -> Holder { Holder { person: p } }
"#;

/// Runs `program` with `args` and returns what it printed; a failed run fails the test with its errors.
fn run(program: &str, args: &[&str]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.wj");
    fs::write(&file, program).unwrap();
    let out = Command::new(WJ)
        .arg("run")
        .args(args)
        .arg(&file)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "wj run {args:?} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Both interpreter engines and the compiled program print `expected`.
fn all_print(program: &str, expected: &str) {
    let program = format!("{TYPES}{program}");
    let compiled = run(&program, &["--compiled"]);
    assert_eq!(compiled, expected, "compiled");
    for engine in ["resolved", "walker"] {
        assert_eq!(
            run(&program, &["--interpret", "--engine", engine]),
            expected,
            "{engine} engine"
        );
    }
}

#[test]
fn self_assignment_changes_the_callers_value() {
    all_print(
        r#"
impl Num {
    fn set(self) { self = Num { n: 9 } }
    fn count(self) { while self.n < 5 { self = Num { n: self.n + 1 } } }
    fn swap_in(self, other: Option<Num>) { if let Some(o) = other { self = o } }
}
impl Person {
    fn older(self) { self = Person { age: self.age + 1, name: "older" } }
    fn older_twice(self) { self.older(); self.older() }
    fn read_after(self) -> int { self = Person { age: 50, name: "r" }; self.age + 1 }
    fn both(self) { self.age = 1; self = Person { age: self.age + 5, name: "both" }; self.age = self.age + 1 }
    fn implicit() { self = Person { age: 77, name: "i" } }
    fn split(self) -> Person { self = Person { age: 9, name: "kept" }; Person { age: self.age + 1, name: "new" } }
    fn copy(self) -> Person { self = Person { age: 8, name: "c" }; self.clone() }
    fn passes(self) -> int { self = Person { age: 30, name: "p" }; read(self) + wrap(self).person.age }
}
impl Light {
    fn next(self) { self = match self { Light::Red => Light::Green, Light::Green => Light::Red } }
    fn arm(self) { match self { Light::Red => { self = Light::Green } Light::Green => { self = Light::Red } } }
    fn id(self) -> int { match self { Light::Red => 0, Light::Green => 1 } }
}
impl Phase {
    fn start(self) { self = match self { Phase::Idle => Phase::Running(1), _ => Phase::Idle } }
    fn show(self) -> string { match self { Phase::Idle => "idle", Phase::Running(n) => "running ${n}" } }
}
impl<T> Slot<T> { fn put(self, value: T) { self = Slot { value: value, writes: self.writes + 1 } } }
impl Reset for Num { fn reset(self) { self = Num { n: 0 } } }
impl Archive for Person { fn archive(self, out: Vec<Person>) { self = Person { age: 3, name: "a" }; out.push(self) } }
fn main() {
    let mut n = Num { n: 1 }
    n.set(); println("set ${n.n}")
    n = Num { n: 1 }
    n.count(); println("loop ${n.n}")
    n.swap_in(Some(Num { n: 33 })); println("if let ${n.n}")
    n.reset(); println("trait ${n.n}")
    let mut p = Person { age: 1, name: "p" }
    p.older_twice(); println("sibling ${p.age} ${p.name}")
    println("read ${p.read_after()} ${p.age}")
    p.both(); println("with fields ${p.age}")
    p.implicit(); println("implicit ${p.age}")
    let q = p.split(); println("returns another ${q.age} ${p.age}")
    let q = p.copy(); println("returns a copy ${q.age} ${p.age}")
    println("passed on ${p.passes()} ${p.age}")
    let mut out: Vec<Person> = []
    p.archive(out); println("trait keeps it ${out.len()} ${p.age}")
    let mut l = Light::Red
    l.next(); println("enum ${l.id()}")
    l.arm(); println("match arm ${l.id()}")
    let mut f = Phase::Idle
    f.start(); println(f.show())
    f.start(); println(f.show())
    let mut s = Slot { value: "a", writes: 0 }
    s.put("b"); s.put("c"); println("generic ${s.value} ${s.writes}")
}
"#,
        "set 9\nloop 5\nif let 33\ntrait 0\nsibling 3 older\nread 51 50\nwith fields 7\nimplicit 77\nreturns another 10 9\nreturns a copy 8 8\npassed on 60 30\ntrait keeps it 1 3\nenum 1\nmatch arm 0\nrunning 1\nidle\ngeneric c 2\n",
    );
}

#[test]
fn the_receiver_can_be_a_nested_field_or_a_list_element() {
    all_print(
        r#"
impl Num { fn add(self, by: int) { self = Num { n: self.n + by } } }
impl Person { fn rename(self, to: string) { self = Person { age: self.age + 1, name: to } } }
impl Team {
    fn promote(self) { self.lead.rename("boss"); self.members[0].rename("first") }
    fn bump(self, r: int, c: int) { self.grid[r][c].add(r * 10 + c) }
}
fn bump(n: Num) { n.add(100) }
fn main() {
    let mut t = Team {
        lead: Person { age: 40, name: "a" },
        members: [Person { age: 20, name: "b" }, Person { age: 21, name: "c" }],
        grid: [[Num { n: 0 }, Num { n: 0 }], [Num { n: 0 }, Num { n: 0 }]],
    }
    t.lead.rename("nested"); println("${t.lead.age} ${t.lead.name}")
    t.members[1].rename("element"); println("${t.members[1].age} ${t.members[1].name} ${t.members[0].name}")
    t.promote(); println("${t.lead.name} ${t.members[0].name} ${t.members[1].name}")
    t.bump(1, 1); t.bump(1, 0); t.bump(1, 1)
    println("${t.grid[1][1].n} ${t.grid[1][0].n} ${t.grid[0][0].n}")
    let mut list = [Num { n: 1 }, Num { n: 2 }]
    for x in mut list { x.add(5) }
    println("${list[0].n} ${list[1].n}")
    let before = list[0]
    list[0].add(1); println("${before.n} ${list[0].n}")
    bump(list[1]); println("${list[1].n}")
    let mut total = Num { n: 0 }
    for i in 0..20000 { total.add(i) }
    println("${total.n}")
}
"#,
        "41 nested\n22 element b\nboss first element\n22 10 0\n6 7\n6 7\n107\n199990000\n",
    );
}

#[test]
fn a_method_that_gives_its_receiver_away_writes_its_own_copy() {
    all_print(
        r#"
impl Person {
    fn with_age(self, age: int) -> Person { self.age = age; self }
    fn with_self(self, age: int) -> Self { self.age = age; return self }
    fn maybe(self, yes: bool) -> Option<Person> { self.age = 60; if yes { Some(self) } else { None } }
    fn held(self) -> Holder { self.age = 61; Holder { person: self } }
    fn filed(self, out: Vec<Person>) { self.age = 62; for i in 0..1 { out.push(self) } }
    fn pair(self) -> (Person, int) { self.age = 63; (self, 1) }
    fn other(self) -> Person { self.age = 2; Person { age: 5, name: "other" } }
}
fn main() {
    let mut p = Person { age: 1, name: "p" }
    println("${p.with_age(7).age} ${p.with_self(8).age} ${p.age}")
    println("${p.maybe(true).is_some()} ${p.held().person.age} ${p.pair().0.age} ${p.age}")
    let mut out: Vec<Person> = []
    p.filed(out); println("${out[0].age} ${p.age}")
    println("${p.other().age} ${p.age}")
}
"#,
        "7 8 1\ntrue 61 63 1\n62 1\n5 2\n",
    );
}

/// The compiled build refuses these today (it emits an owned `self` without `mut`), so there is no compiled answer to
/// compare: the receiver is the method's own, and the caller keeps its value.
#[test]
fn self_assignment_in_a_consuming_method_rebinds_the_local_copy() {
    let program = format!(
        r#"{TYPES}
impl Person {{
    fn replaced(self) -> Person {{ self = Person {{ age: 9, name: "w" }}; self }}
    fn stored(self, out: Vec<Person>) {{ self = Person {{ age: 9, name: "w" }}; out.push(self) }}
}}
fn main() {{
    let mut p = Person {{ age: 1, name: "p" }}
    let r = p.replaced(); println("${{r.age}} ${{p.age}}")
    let mut out: Vec<Person> = []
    p.stored(out); println("${{out[0].age}} ${{p.age}}")
}}
"#
    );
    for engine in ["resolved", "walker"] {
        assert_eq!(
            run(&program, &["--interpret", "--engine", engine]),
            "9 1\n9 1\n",
            "{engine} engine"
        );
    }
}
