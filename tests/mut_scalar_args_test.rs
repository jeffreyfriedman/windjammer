//! Scalar and string `edit` parameters (SPEC-OWN-004): a place argument (local, struct field, vec element) is the
//! caller's and is written through; a literal, constant or expression is first named by a `let mut` local, whose
//! writes stay with that local. Every case is built, compiled by rustc, run, and compared with the tree walker.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn walker(p: &Path) -> Result<String, String> {
    let o = Command::new(WJ).args(["run", "--interpret", "--no-lint", "--engine", "walker"]).arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    if !o.status.success() {
        return Err(format!("walker: {}", String::from_utf8_lossy(&o.stderr)));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into())
}

fn compiled(p: &Path, scratch: &Scratch) -> Result<String, String> {
    let out = scratch.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let b = Command::new(WJ).args(["build", "--no-cargo", "--no-lint", "-o"]).arg(&out).arg(p).output().unwrap();
    if !b.status.success() {
        return Err(format!("wj build: {}", String::from_utf8_lossy(&b.stderr)));
    }
    let rs = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.path()).find(|f| f.extension().is_some_and(|e| e == "rs")).expect("no .rs emitted");
    let bin = scratch.join("prog");
    let r = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(&rs).output().unwrap();
    if !r.status.success() {
        return Err(format!("rustc: {}", String::from_utf8_lossy(&r.stderr)));
    }
    let run = Command::new(&bin).output().unwrap();
    Ok(String::from_utf8_lossy(&run.stdout).into())
}

/// `Some(difference)` unless the compiled program and the walker both print exactly `want`.
fn mismatch(name: &str, source: &Path, want: &str) -> Option<String> {
    let scratch = Scratch::new("mutscalar");
    let w = walker(source);
    let c = compiled(source, &scratch);
    let ok = |r: &Result<String, String>| r.as_ref().is_ok_and(|s| s.trim_end() == want);
    (!ok(&w) || !ok(&c)).then(|| format!("{name}: expected {want:?}\n  walker   {w:?}\n  compiled {c:?}\n"))
}

// Owner, 2026-12-02 (rc.5): "An unmarked scalar parameter that is written AND returned, stored or captured is the same
// compile error on every engine". So a program that stores or captures one names a local copy first.
const CASES: &[(&str, &str, &str)] = &[
    (
        "int: literal, negative literal, expression, call, field, element, loop",
        r#"
struct P { x: int, v: Vec<int> }
fn g(edit x: int) {
    x += 10
    println("${x}")
}
fn seven() -> int { 7 }
fn main() {
    let mut p = P { x: 1, v: [1, 2, 3] }
    let mut v = [1, 2, 3]
    let mut a = 5
    g(edit a)
    let mut t1 = 7
    g(edit t1)
    let mut t2 = -7
    g(edit t2)
    let mut t3 = a + 1
    g(edit t3)
    let mut t4 = seven()
    g(edit t4)
    g(edit p.x)
    g(edit p.v[1])
    g(edit v[0])
    for i in 0..2 {
        let mut t5 = 3
        g(edit t5)
        g(edit v[i])
        g(edit a)
    }
    println("${a} ${p.x} ${p.v[1]} ${v[0]} ${v[1]}")
}
"#,
        "15\n17\n3\n26\n17\n11\n12\n11\n13\n21\n25\n13\n12\n35\n35 11 12 21 12",
    ),
    (
        "a constant is a value",
        r#"
const K: int = 4
const F: f32 = 0.5
fn g(edit x: int) {
    x += 10
    println("${x}")
}
fn h(edit x: f32) {
    x = x * 3.0
    println("${x}")
}
fn main() {
    let mut k = K
    g(edit k)
    let mut f = F
    h(edit f)
}
"#,
        "14\n1.5",
    ),
    (
        "f32, bool, string and i32 formals",
        r#"
fn f(edit x: f32, edit b: bool, edit s: string, edit n: i32) {
    x = x * 2.0 + x
    b = !b
    s.push_str("!")
    n = n + n * 2
    println("${x} ${b} ${s} ${n}")
}
fn main() {
    let mut x: f32 = 1.5
    let mut b = true
    let mut s = "a"
    let mut n: i32 = 2
    f(edit x, edit b, edit s, edit n)
    let (mut x1, mut b1, mut s1, mut n1): (f32, bool, string, i32) = (1.5, true, "lit", 3)
    f(edit x1, edit b1, edit s1, edit n1)
    let (mut x2, mut b2, mut s2, mut n2): (f32, bool, string, i32) = (-1.5, false, "lit", -3)
    f(edit x2, edit b2, edit s2, edit n2)
    let (mut x3, mut b3, mut s3, mut n3) = (x + 1.0, !b, s + "z", n + 1)
    f(edit x3, edit b3, edit s3, edit n3)
    println("${x} ${b} ${s} ${n}")
}
"#,
        "4.5 false a! 6\n4.5 false lit! 9\n-4.5 true lit! -9\n16.5 false a!z! 21\n4.5 false a! 6",
    ),
    (
        "method receivers and associated functions",
        r#"
struct P { x: int }
impl P {
    fn m(self, edit d: int) {
        d += self.x
        let total = d
        self.x = total
    }
    fn s(self, edit t: string, edit d: f32, edit b: bool) {
        t.push_str("!")
        d += 1.0
        b = !b
        println("${t} ${d} ${b} ${self.x}")
    }
    fn make(edit n: int) -> P {
        n += 1
        let x = n
        P { x: x }
    }
}
fn main() {
    let mut p = P { x: 1 }
    let mut v = [1, 2, 3]
    let mut d = 2
    p.m(edit d)
    let mut d1 = 3
    p.m(edit d1)
    let mut d2 = -3
    p.m(edit d2)
    let mut d3 = d + 1
    p.m(edit d3)
    p.m(edit v[2])
    for i in 0..2 {
        let mut d4 = 1
        p.m(edit d4)
    }
    let mut n = 4
    let q = P.make(edit n)
    let mut t = "s"
    let mut e: f32 = 1.0
    let mut b = true
    p.s(edit t, edit e, edit b)
    let (mut t1, mut e1, mut b1): (string, f32, bool) = ("lit", 2.0, false)
    p.s(edit t1, edit e1, edit b1)
    let (mut t2, mut e2, mut b2): (string, f32, bool) = ("lit" + "z", -2.0, !b)
    p.s(edit t2, edit e2, edit b2)
    println("${p.x} ${v[2]} ${d} ${q.x} ${t} ${e} ${b}")
}
"#,
        "s! 2 false 12\nlit! 3 true 12\nlitz! -1 false 12\n12 10 3 5 s! 2 false",
    ),
    (
        "reads of the written parameter in the callee, and passing it on",
        r#"
fn g(edit x: int) { x += 10 }
fn h(x: int) -> int { x * 2 }
fn f(edit x: int, edit y: int) {
    x += y
    y *= 2
    let mut arr = [0, 0, 0, 0, 0, 0, 0, 0]
    let last = y
    arr[x] = last
    g(edit x)
    let mut y1 = y + 1
    g(edit y1)
    let mut two = 2
    g(edit two)
    x = h(x + 1)
    if x > 10 && y != 3 { println("big") }
    println("${x} ${-x} ${arr[3]} ${x.min(y)} ${y.max(x)} ${x as f64} ${(x + 1).abs()}")
}
fn main() {
    let mut a = 1
    let mut b = 2
    f(edit a, edit b)
    let mut c = 1
    let mut e = 2
    f(edit c, edit e)
    println("${a} ${b}")
}
"#,
        "big\n28 -28 4 4 28 28 29\nbig\n28 -28 4 4 28 28 29\n28 4",
    ),
    (
        "a binding of the parameter's name is another variable",
        r#"
fn g(edit x: int, v: Vec<int>) {
    x += 1
    let by = x
    let r: int = v.map(|k| k + by).sum()
    let ok = v.any(|x| x > 2)
    println("${r} ${ok}")
    for x in v { println("${x}") }
    match Some(4) {
        Some(x) => println("${x}"),
        None => println("none"),
    }
    if let Some(x) = Some(9) { println("${x}") }
    println("${x}")
}
fn f(edit x: int) {
    x += 1
    let x = 100
    println("${x}")
}
fn main() {
    let mut a = 1
    let mut v = [1, 2, 3]
    g(edit a, v)
    let mut five = 5
    g(edit five, v)
    f(edit a)
    let mut three = 3
    f(edit three)
    println("${a}")
}
"#,
        "12 true\n1\n2\n3\n4\n9\n2\n24 true\n1\n2\n3\n4\n9\n6\n100\n100\n3",
    ),
];

#[test]
fn written_scalar_parameters_take_places_and_values_as_the_walker_does() {
    let scratch = Scratch::new("mutscalar_src");
    let bad: Vec<String> = CASES
        .iter()
        .enumerate()
        .filter_map(|(i, (name, source, want))| {
            let p = scratch.join(&format!("case{i}.wj"));
            std::fs::write(&p, source).unwrap();
            mismatch(name, &p, want)
        })
        .collect();
    assert!(bad.is_empty(), "{} of {} cases differ:\n{}", bad.len(), CASES.len(), bad.join("\n"));
}

#[test]
fn the_engine_parity_program_compiles_and_prints_what_the_walker_prints() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine_parity/step_inline_mutscalar.wj");
    let want = walker(&p).unwrap();
    assert!(!want.trim().is_empty());
    let bad = mismatch("step_inline_mutscalar.wj", &p, want.trim_end());
    assert!(bad.is_none(), "{}", bad.unwrap());
}
