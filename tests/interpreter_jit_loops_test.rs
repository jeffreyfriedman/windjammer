#![cfg(feature = "jit")]

//! ADR-0020 round 3: machine-code loops (`resolved/jit/osr.rs`) are a second implementation of the
//! walker's arithmetic, comparisons, casts, `Vec` and field access, so they are checked against the
//! tree walker over generated programs: hot `while` loops over `i32`, `int`, `usize`, `u8`, `f64`
//! and `bool` locals, `Vec<int>`/`Vec<f64>`/`Vec<bool>` elements and fields of a `Vec` of structs,
//! with overflows, out-of-bounds indices, zero divisors, NaN/infinities/`-0.0`, `break`/`continue`
//! and nested loops. Every program runs under the walker, under the resolved engine with every loop
//! entering machine code at its first iteration (`WJ_JIT_LOOP_HOT=0`), with the default threshold,
//! and with `--no-jit`; stdout, stderr and the exit status must be identical.
//!
//! In debug builds, a mutant (`tests/common/mutant.rs`) removes one check from the machine code; the mutation gate
//! asserts the generator notices each one.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len() as u64) as usize]
    }
}

const LEN: u64 = 64;

/// An `int` expression (the loop counter `i`, `b`, elements of `v`, casts of the others).
fn int_expr(r: &mut Rng, d: u32) -> String {
    if d == 0 || r.below(3) == 0 {
        return match r.below(9) {
            0 => (r.below(2000) as i64 - 1000).to_string(),
            1 => format!("v[(i * {}) % {LEN}]", 1 + r.below(13)),
            2 => "(a as int)".into(),
            3 => "(c as int)".into(),
            4 => "(u as int)".into(),
            5 => "ps[i % 4].n".into(),
            6 => format!("({} as int)", r.pick(&["x", "y", "fs[i % 8]"])),
            7 => "b".into(),
            _ => "i".into(),
        };
    }
    let op = r.pick(&["+", "-", "*", "%", "/", "+", "-", "&", "^"]);
    let rhs = if matches!(op, "%" | "/") { (1 + r.below(97)).to_string() } else { int_expr(r, d - 1) };
    format!("({} {op} {rhs})", int_expr(r, d - 1))
}

fn float_expr(r: &mut Rng, d: u32) -> String {
    if d == 0 || r.below(3) == 0 {
        return match r.below(8) {
            0 => r.pick(&["0.5", "1.0", "-2.25", "1e300", "0.0", "-0.0", "3.0"]).into(),
            1 => "x".into(),
            2 => "y".into(),
            3 => "fs[i % 8]".into(),
            4 => "ps[i % 4].x".into(),
            5 => "(i as f64)".into(),
            6 => format!("({}).sqrt()", r.pick(&["x", "y", "-x"])),
            _ => format!("({}).{}()", r.pick(&["x", "y"]), r.pick(&["abs", "floor", "ceil", "trunc", "round"])),
        };
    }
    let op = r.pick(&["+", "-", "*", "/", "%", "*"]);
    format!("({} {op} {})", float_expr(r, d - 1), float_expr(r, d - 1))
}

fn cond(r: &mut Rng) -> String {
    let c = match r.below(6) {
        0 => format!("{} {} {}", float_expr(r, 1), r.pick(&["<", "<=", ">", ">=", "==", "!="]), float_expr(r, 1)),
        1 => format!("bs[i % {LEN}]"),
        2 => format!("c {} {}", r.pick(&["<", ">=", "=="]), r.below(50)),
        3 => "f".into(),
        _ => format!("{} {} {}", int_expr(r, 1), r.pick(&["<", "<=", ">", ">=", "==", "!="]), int_expr(r, 1)),
    };
    match r.below(5) {
        0 => format!("{c} && {}", cond_leaf(r)),
        1 => format!("!({c}) || {}", cond_leaf(r)),
        _ => c,
    }
}

fn cond_leaf(r: &mut Rng) -> String {
    format!("i % {} == 0", 2 + r.below(9))
}

/// A statement of the main loop body (`inner`: inside a nested `while`, where `continue` would skip
/// the inner counter).
fn stmt(r: &mut Rng, depth: u32, iters: u64, inner: bool) -> String {
    let late = iters - 1 - r.below(iters / 4);
    let k = loop {
        let k = r.below(32);
        let ok = match k {
            19 => !inner,
            21 => depth < 2 && !inner,
            16 => depth < 3,
            _ => true,
        };
        if ok {
            break k;
        }
    };
    match k {
        0 => format!("a = ({} % 1000) as i32", int_expr(r, 2)),
        1 => format!("a {}= (i % 7) as i32", r.pick(&["+", "-", "*"])),
        2 => format!("b = {} % 1000003", int_expr(r, 2)),
        3 => format!("b {}= {}", r.pick(&["+", "-", "*"]), int_expr(r, 1)),
        4 => "c = c + (i % 5) as usize".to_string(),
        5 => format!("c {}= 1", r.pick(&["+", "-"])),
        6 => format!("u = u + {}", r.pick(&["1", "(i % 3) as u8", "2"])),
        7 => format!("x = {}", float_expr(r, 2)),
        8 => format!("y {}= {}", r.pick(&["+", "-", "*", "/"]), float_expr(r, 1)),
        9 => format!("f = {}", cond(r)),
        10 => format!("v[(i * {}) % {LEN}] = {}", 1 + r.below(11), int_expr(r, 1)),
        11 => format!("v[i % {LEN}] {}= {}", r.pick(&["+", "-"]), int_expr(r, 1)),
        12 => format!("fs[i % 8] = {}", float_expr(r, 1)),
        13 => format!("bs[(i + {}) % {LEN}] = {}", r.below(9), cond(r)),
        14 => format!("ps[i % 4].x += {}", float_expr(r, 1)),
        15 => format!("ps[(i + 1) % 4].n = {} % 997", int_expr(r, 1)),
        16 => format!("if {} {{\n{}\n}} else {{\n{}\n}}", cond(r), stmt(r, depth + 1, iters, inner), stmt(r, depth + 1, iters, inner)),
        // planted edges, late enough that the loop is in machine code
        17 => planted(r.below(8), late),
        // a literal-typed value stored into the `i32` local keeps `i32` only while it fits (`retag`)
        22 => format!("a = i * {}", r.pick(&["3", "3000000", "-1000000"])),
        23 => "a = a + 1".into(),
        // statements outside the machine-code subset run as closure code from inside the loop
        24 => format!("b = h(b) + {}", r.below(5)),
        25 => format!("if i % {} == 0 {{ println(\"p ${{b}} ${{x}}\") }}", 97 + r.below(200)),
        26 => "let w = h(a as int)\nb = (b + w) % 1000003".to_string(),
        18 => format!("let t = {}\nb = (b + t) % 1000003", int_expr(r, 2)),
        // a struct local and small methods on it, which machine code inlines
        27 => format!("g = g.add(V2 {{ x: i % {}, y: b % 7 }})", 2 + r.below(12)),
        28 => "b = (b + g.dot(V2 { x: 1, y: i % 3 })) % 1000003".into(),
        29 => "let t = V2 { x: a as int, y: i }\nb = (b + t.twice().dot(g)) % 1000003".into(),
        30 => r.pick(&["g = g.wrap()", "g.x = g.x % 1000 + 1", "b = (b + g.norm()) % 1000003", "g.y -= i % 5"]).into(),
        31 => "b = (b + g.add(g).div(1 + i % 4)) % 1000003".into(),
        19 => format!("if {} {{ continue }}", cond_leaf(r)),
        20 => format!("if i == {late} {{ break }}"),
        21 if r.below(2) == 0 => format!(
            "for j in {}{} {{\n{}\n}}",
            r.pick(&["0..", "1..=", "(c % 3)..", "(i % 2)..="]),
            1 + r.below(4),
            stmt(r, depth + 1, iters, true).replace("i % ", "(i + j as int) % ")
        ),
        _ => format!(
            "let mut j = 0\nwhile j < {} {{\n{}\nj += 1\n}}",
            1 + r.below(4),
            stmt(r, depth + 1, iters, true).replace("i % ", "(i + j) % ")
        ),
    }
}

/// An edge reached at a late iteration (`late`), when the loop runs as machine code: a zero divisor,
/// an index past the end (read and write), `usize` underflow, `i32`, `u8` and `int` overflow.
fn planted(kind: u64, late: u64) -> String {
    match kind {
        0 => format!("if i == {late} {{ b = b / (i - {late}) }}"),
        1 => format!("if i == {late} {{ b = v[i + {LEN}] }}"),
        2 => format!("if i == {late} {{ c = c - 1000000 }}"),
        3 => format!("if i == {late} {{ a = a * 100000 * 100000 }}"),
        4 => format!("if i == {late} {{ u = u + 255 }}"),
        5 => format!("if i == {late} {{ v[{late} % {LEN} + {LEN}] = 1 }}"),
        // a zero divisor inside a method machine code inlines (its frame is in the backtrace)
        6 => format!("if i == {late} {{ b = g.div(i - {late}) }}"),
        // an `int` overflow inside an inlined method (nothing else plants one: the random mix rarely does)
        7 => format!("if i == {late} {{ b = V2 {{ x: b + 4611686018427387904, y: 1 }}.dot(V2 {{ x: 2, y: 0 }}) }}"),
        // a panic inside a function a closure-run statement calls (its frame is in the backtrace)
        _ => format!("if i == {late} {{ b = h(-1) }}"),
    }
}

fn program(seed: u64) -> String {
    let mut r = Rng(seed.wrapping_mul(0x9e3779b97f4a7c15) | 1);
    let iters = 400 + r.below(1500);
    let mut body = String::new();
    for _ in 0..2 + r.below(5) {
        body += &stmt(&mut r, 0, iters, false);
        body.push('\n');
    }
    // NaN appears in machine code (its `!=` is unordered): one program in three
    if seed % 3 == 1 {
        body += "if i % 50 == 0 { y = y * 0.0 / 0.0 }\nf = f || y != y\n";
    }
    // a literal too large for `i32` stored into the `i32` local stays a literal (`retag`): one in three
    if seed % 3 == 2 {
        body += "if i > 800 {\na = i * 3000000\na = a + 1\n}\n";
    }
    // every third program has one edge of each kind in turn, so each kind is exercised
    if seed.is_multiple_of(3) {
        body += &planted((seed / 3) % 9, iters - 1 - r.below(iters / 4));
        body.push('\n');
    }
    format!(
        "struct P {{\n    x: f64,\n    n: int,\n}}\n\nfn h(x: int) -> int {{\n    if x < 0 {{ return 1000 / (x + 1) }}\n    x % 1000 + 1\n}}\n\nstruct V2 {{\n    x: int,\n    y: int,\n}}\n\nimpl V2 {{\n    fn add(self, o: V2) -> V2 {{ V2 {{ x: self.x + o.x, y: self.y + o.y }} }}\n    fn dot(self, o: V2) -> int {{ self.x * o.x + self.y * o.y }}\n    fn twice(self) -> V2 {{ self.add(self) }}\n    fn wrap(self) -> V2 {{\n        let m = 1000\n        V2 {{ x: self.x % m, y: self.y % m }}\n    }}\n    fn div(self, d: int) -> int {{ self.x / d }}\n    fn norm(self) -> int {{ if self.x < 0 {{ -self.x }} else {{ self.x }} }}\n}}\n\nfn main() {{
    let mut v: Vec<int> = Vec::new()
    let mut fs: Vec<f64> = Vec::new()
    let mut bs: Vec<bool> = Vec::new()
    let mut ps: Vec<P> = Vec::new()
    let mut k = 0
    while k < {LEN} {{
        v.push(k * {m} % 101)
        fs.push(k as f64 * {fl})
        bs.push(k % 3 == 0)
        k += 1
    }}
    let mut q = 0
    while q < 4 {{
        ps.push(P {{ x: q as f64 * 0.5, n: q }})
        q += 1
    }}
    let mut a: i32 = {a0}
    let mut b: int = {b0}
    let mut c: usize = {c0}
    let mut u: u8 = {u0}
    let mut x: f64 = {x0}
    let mut y = {y0}
    let mut f = false
    let mut n = 0
    let mut g = V2 {{ x: 1, y: 2 }}
{head}
        n += 1
{body}    }}
    println(\"${{a}} ${{b}} ${{c}} ${{u}} ${{x}} ${{y}} ${{f}} ${{n}}\")
    println(\"${{v[0]}} ${{v[{last}]}} ${{fs[1]}} ${{bs[2]}} ${{ps[0].x}} ${{ps[3].n}} ${{g.x}} ${{g.y}}\")
}}
",
        m = 1 + r.below(50),
        fl = r.pick(&["0.5", "1.25", "-3.0"]),
        a0 = r.below(100),
        b0 = r.below(1000),
        c0 = r.below(20),
        u0 = r.below(200),
        x0 = r.pick(&["0.0", "1.5", "-2.0", "1e10"]),
        y0 = r.pick(&["0.25", "2.0", "-1.0"]),
        last = LEN - 1,
        head = if r.below(3) == 0 {
            format!("    for i in 1..={iters} {{")
        } else {
            format!("    let mut i = 0\n    while i < {iters} {{\n        i += 1")
        },
    )
}

type Outcome = (Vec<u8>, Vec<u8>, Option<i32>);

fn run(path: &Path, engine: &str, extra: &[&str], env: &[(&str, &str)]) -> Outcome {
    run_armed(path, engine, extra, env, Arm::NONE)
}

fn run_armed(path: &Path, engine: &str, extra: &[&str], env: &[(&str, &str)], arm: Arm) -> Outcome {
    let mut c = Command::new(WJ);
    c.args(["run", "--interpret", "--no-lint", "--engine", engine]).args(extra).arg(path).stdin(std::process::Stdio::null());
    arm.apply(c.env_remove("WJ_JIT").env_remove("WJ_JIT_LOOP_HOT").env_remove("WJ_JIT_DEBUG"));
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.output().unwrap();
    (o.stdout, o.stderr, o.status.code())
}

fn show(o: &Outcome) -> String {
    format!("exit {:?}\n{}{}", o.2, String::from_utf8_lossy(&o.0), String::from_utf8_lossy(&o.1))
}

/// Seeds `seeds`: the programs where some configuration differs from the walker.
fn differences(dir: &Path, seeds: std::ops::RangeInclusive<u64>, configs: &[(&str, &[&str], &[(&str, &str)])], outcomes: &mut Vec<Option<i32>>) -> Vec<String> {
    let mut diffs = Vec::new();
    for seed in seeds {
        let p = dir.join(format!("loops_{seed}.wj"));
        std::fs::write(&p, program(seed)).unwrap();
        let base = run(&p, "walker", &[], &[]);
        outcomes.push(base.2);
        for (label, extra, env) in configs {
            let o = run(&p, "resolved", extra, env);
            if o != base {
                diffs.push(format!("seed {seed} ({label}):\n{}\n--- walker {}\n--- {label} {}", program(seed), show(&base), show(&o)));
            }
        }
    }
    diffs
}

#[test]
fn machine_code_loops_match_the_walker() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut outcomes = Vec::new();
    let configs: &[(&str, &[&str], &[(&str, &str)])] =
        &[("eager jit", &[], &[("WJ_JIT_LOOP_HOT", "0")]), ("default jit", &[], &[]), ("--no-jit", &["--no-jit"], &[])];
    let diffs = differences(tmp.path(), 1..=150, configs, &mut outcomes);
    let clean = outcomes.iter().filter(|o| **o == Some(0)).count();
    let panics = outcomes.iter().filter(|o| **o == Some(101)).count();
    // the generator must exercise both the machine-code path and the exits that end in a panic
    assert!(clean >= 20 && panics >= 20, "clean {clean}, panicking {panics}: {outcomes:?}");
    assert!(diffs.is_empty(), "{} programs differ:\n{}", diffs.len(), diffs.join("\n=====\n"));
}

/// The generated loops must actually run as machine code (not be refused by the lowering).
#[test]
fn generated_loops_enter_machine_code() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut compiled = 0;
    let n = 40;
    let mut inlined = 0;
    for seed in 1..=n {
        let p = tmp.path().join(format!("cov_{seed}.wj"));
        std::fs::write(&p, program(seed)).unwrap();
        let src = program(seed);
        let line = 1 + src.lines().position(|l| l.starts_with("    while i < ") || l.starts_with("    for i in ")).unwrap();
        let o = run(&p, "resolved", &[], &[("WJ_JIT_LOOP_HOT", "0"), ("WJ_JIT_DEBUG", "1")]);
        let err = String::from_utf8_lossy(&o.1);
        if err.lines().any(|l| l.starts_with("[jit] loop") && l.ends_with(&format!("cov_{seed}.wj:{line}: compiled"))) {
            compiled += 1;
        }
        if err.lines().any(|l| l.ends_with(&format!("cov_{seed}.wj:{line}: inlines method calls"))) {
            inlined += 1;
        }
    }
    assert!(compiled * 10 >= n * 7, "only {compiled} of {n} generated programs ran a loop in machine code");
    assert!(inlined * 4 >= n, "only {inlined} of {n} generated loops inlined a method call");
}

/// The eager machine-code outcomes of the generated programs `files`, and for the baseline only the number whose
/// loop the debug report shows compiled.
#[cfg(debug_assertions)]
#[derive(Debug)]
struct Generated {
    outcomes: Vec<Outcome>,
    compiled: Option<usize>,
}

/// Mutation gate (debug builds): each check left out of the machine code makes some program differ. Each is judged
/// on generated programs that, without it, match the walker and mostly run their loop as machine code.
#[test]
#[cfg(debug_assertions)]
fn every_machine_code_check_is_load_bearing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut files = Vec::new();
    for seed in 1..=60u64 {
        let p = tmp.path().join(format!("cov_{seed}.wj"));
        let src = program(seed);
        let line = 1 + src.lines().position(|l| l.starts_with("    while i < ") || l.starts_with("    for i in ")).unwrap();
        std::fs::write(&p, &src).unwrap();
        files.push((p, format!("cov_{seed}.wj:{line}: compiled")));
    }
    let walker: Vec<Outcome> = files.iter().map(|(p, _)| run(p, "walker", &[], &[])).collect();
    let runner = |a: Arm| Generated {
        outcomes: files.iter().map(|(p, _)| run_armed(p, "resolved", &[], &[("WJ_JIT_LOOP_HOT", "0")], a)).collect(),
        compiled: a.is_baseline().then(|| {
            let debug = [("WJ_JIT_LOOP_HOT", "0"), ("WJ_JIT_DEBUG", "1")];
            let shows = |(p, verdict): &(std::path::PathBuf, String)| {
                String::from_utf8_lossy(&run(p, "resolved", &[], &debug).1).lines().any(|l| l.starts_with("[jit] loop") && l.ends_with(verdict.as_str()))
            };
            files.iter().filter(|f| shows(f)).count()
        }),
    };
    let reach = |g: &Generated| g.outcomes == walker && g.compiled.is_some_and(|n| n * 10 >= files.len() * 7);
    for m in ["overflow", "range", "divzero", "bounds", "nan", "retag"] {
        mutant::killed("60 generated programs", m, &runner, ("the walker's output, most loops in machine code", &reach), &|_, g| g.outcomes != walker)
            .unwrap_or_else(|e| panic!("{e}"));
    }
}

/// Mutation gate (debug builds) on the corpus programs written for checks the generator does not reach:
/// the box the first write after a struct `let` makes for its closures (`box`), and the closure engine's
/// in-place `match m.get(&k)` lookup (`mapget`: on map_get_wild.wj, whose string-keyed maps the machine-code loops decline;
/// map_get_match.wj's integer-keyed loops run in machine code, which has its own lookup) and `m.insert(k, x)` into a shared map (`mapins`), the rebinding of a
/// reference variable by `r = &mut x` (`refwrite`: written through instead), and the machine-code loop's fresh
/// resolution of a vector after closure code rebinds the reference to it (`vecstale`), and its in-place stores into
/// a packed vector (`viewidx`: every element written at index 0), and the write-through of a number parameter
/// that is reassigned whole (`paramassign`: the callee's copy), and the receiver's place for a method without `self` that
/// assigns `self.field` (`implicitself`: by value again), and the lean map helpers (`mapleanfound`: an absent key reported present) and the resolved-cell hit table
/// (`cellhitstale`: kept after closure code rebinds a reference), and the read views of packed vectors (`readviewshared`: built on a
/// body someone else shares; `viewreadidx`: every inline read at index 0).
#[test]
#[cfg(debug_assertions)]
fn every_corpus_check_is_load_bearing() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine_parity");
    // (mutant, program, the `[fast]`/`[fallback]` counter that shows the program takes the mutated path)
    for (m, file, path) in [
        ("box", "jit_loop_inline.wj", "inline"),
        ("mapget", "map_get_wild.wj", "mapget"),
        ("mapins", "map_get_match.wj", "mapins"),
        ("refwrite", "vp_ref_rebind.wj", "vecresolve"),
        ("vecstale", "vp_ref_rebind.wj", "vecresolve"),
        ("viewidx", "packed_vecs.wj", "packedstore"),
        ("implicitself", "vp_implicit_self.wj", "walkercall"),
        ("paramassign", "vp_param_reassign.wj", "placeargs"),
        ("mapleanfound", "jit_map_lean.wj", "mapleanget"),
        ("cellhitstale", "vp_ref_rebind.wj", "vecresolve"),
        ("readviewshared", "jit_vec_view.wj", "packedread"),
        ("viewreadidx", "jit_vec_view.wj", "packedread"),
    ] {
        let p = root.join(file);
        let base = run(&p, "walker", &[], &[]);
        let eager = [("WJ_JIT_LOOP_HOT", "0")];
        let runner = |a: Arm| {
            let debug = a.is_baseline().then(|| String::from_utf8_lossy(&run(&p, "resolved", &[], &[eager[0], ("WJ_JIT_DEBUG", "1")]).1).into_owned());
            (run_armed(&p, "resolved", &[], &eager, a), debug)
        };
        let what = format!("the walker's output, and `{path}` counted");
        let reach = |o: &(Outcome, Option<String>)| o.0 == base && o.1.as_deref().is_some_and(|e| counter(e, path) > 0);
        mutant::killed(file, m, &runner, (&what, &reach), &|_, o| o.0 != base).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// Counter `name` of the `[fast]` or `[fallback]` lines of a debug report, 0 when absent.
#[cfg(debug_assertions)]
fn counter(report: &str, name: &str) -> u64 {
    let lines = report.lines().filter_map(|l| l.strip_prefix("[fast] ").or_else(|| l.strip_prefix("[fallback] ")));
    let words: Vec<&str> = lines.flat_map(|l| l.split_whitespace()).collect();
    words.chunks(2).find(|w| w[0] == name).and_then(|w| w.get(1)?.parse().ok()).unwrap_or(0)
}
