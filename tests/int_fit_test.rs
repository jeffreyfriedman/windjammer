//! ADR-0015, SPEC-NUM-029 to SPEC-NUM-031: an integer reaches a type that may not hold it only through a cast, `as` stops
//! the program when the value does not fit, and a constant that does not fit is refused before the program runs. The
//! checker, the build and both engines give the same verdict.

use std::process::{Command, Output, Stdio};

fn wj_in(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(args)
        .arg("main.wj")
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn wj(args: &[&str], program: &str) -> (Option<i32>, String, String) {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("main.wj"), program).unwrap();
    let o = wj_in(d.path(), args);
    (o.status.code(), text(&o.stdout), text(&o.stderr))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Every way to look at a program refuses it with `message`, and none runs a line of it.
fn refused_everywhere(program: &str, message: &str) {
    for args in [
        &["check"][..],
        &["build", "--no-cargo"],
        &["run", "--interpret", "--no-lint"],
        &["run", "--compiled", "--no-lint"],
    ] {
        let (code, out, err) = wj(args, program);
        let all = format!("{out}{err}");
        assert_eq!(
            code,
            Some(1),
            "`wj {}` accepts\n{program}\n{all}",
            args.join(" ")
        );
        assert!(
            all.contains("error[WJ0003]") && all.contains(message),
            "`wj {}` does not say `{message}`:\n{program}\n{all}",
            args.join(" ")
        );
    }
}

/// A type with a `len` and a `count` of its own, which are no sizes.
const ODD: &str = "struct Odd { n: int }\nimpl Odd {\n    fn len(self) -> int { self.n }\n    fn count(self) -> usize { usize::MAX }\n}\n";

/// Both engines print `before`, then stop with `message`; the checker, which cannot know the value, accepts the program.
fn stops_in_both(body: &str, message: &str) {
    let program = format!("use std::strings\n{ODD}fn get(s: string) -> int {{ s.parse::<int>().unwrap_or(0) }}\nfn main() {{\n    println(\"before\")\n{body}\n    println(\"after\")\n}}\n");
    let (code, out, err) = wj(&["check"], &program);
    assert_eq!(code, Some(0), "{program}\n{out}{err}");
    for engine in ["--interpret", "--compiled"] {
        let (code, out, err) = wj(&["run", engine, "--no-lint"], &program);
        assert_eq!(
            (code, out.as_str()),
            (Some(101), "before\n"),
            "{engine}\n{program}\n{err}"
        );
        assert!(
            err.contains(message),
            "{engine} does not say `{message}`:\n{program}\n{err}"
        );
    }
}

fn all_at_once<'a>(cases: &'a [(&'a str, &'a str)], one: fn(&'a str, &'a str)) {
    for four in cases.chunks(4) {
        std::thread::scope(|s| {
            for (program, message) in four {
                s.spawn(move || one(program, message));
            }
        });
    }
}

#[test]
fn a_cast_stops_the_program_when_the_value_does_not_fit() {
    all_at_once(
        &[
            ("    let n = get(\"300\")\n    println(\"${n as u8}\")", "300 does not fit in `u8`"),
            ("    let n = get(\"-129\")\n    println(\"${n as i8}\")", "-129 does not fit in `i8`"),
            ("    let n = get(\"5000000000\")\n    let m = n as i32\n    println(\"${m}\")", "5000000000 does not fit in `i32`"),
            ("    let n = get(\"-7\")\n    println(\"${n as u64}\")", "-7 does not fit in `u64`"),
            ("    let n = \"18446744073709551615\".parse::<u64>().unwrap_or(0)\n    println(\"${n as int}\")", "18446744073709551615 does not fit in `int`"),
            // the middle type counts, though the last one could hold the value
            ("    let n = get(\"4294967298\")\n    println(\"${(n as i32) as usize}\")", "4294967298 does not fit in `i32`"),
            ("    for c in \"→\".chars() {\n        println(\"${c as u8}\")\n    }", "8594 does not fit in `u8`"),
            ("    let x = \"-5.5\".parse::<f64>().unwrap_or(0.0)\n    println(\"${(x as i32) as usize}\")", "-5 does not fit in `usize`"),
            ("    let odd = Odd { n: get(\"-1\") }\n    println(\"${odd.len() as usize}\")", "-1 does not fit in `usize`"),
            ("    let odd = Odd { n: 1 }\n    println(\"${odd.count() as int}\")", "18446744073709551615 does not fit in `int`"),
            // a position before the start is not the start of the text
            ("    let k = get(\"-1\")\n    println(strings.substring(\"hello\", 0, k as usize))", "-1 does not fit in `usize`"),
            // a loop the interpreter compiles after some rounds
            ("    let mut total: u8 = 0\n    for i in 0..400 {\n        total = total ^ (i as u8)\n    }\n    println(\"${total}\")", "256 does not fit in `u8`"),
        ],
        stops_in_both,
    );
}

/// Every way to get an `int` meets every place that is an `i32`: each pair is a function of one program, and each must be
/// refused. 4294967297 is 1 when it is cut.
#[test]
fn every_int_is_refused_in_every_narrower_place() {
    // the setup, the value, and what closes the setup
    let values = [
        (r#""#, r#"n"#, ""),
        (r#"let p = mk()"#, r#"p.at"#, ""),
        (r#"let p = mk()"#, r#"p.inner.v"#, ""),
        (r#"let p = mk()"#, r#"p.pair.0"#, ""),
        (r#"let t = (big(), 1)"#, r#"t.0"#, ""),
        (r#"let (x, _y) = two()"#, r#"x"#, ""),
        (r#"let g = G { v: big() }"#, r#"g.v"#, ""),
        (r#"let a: Id = big()"#, r#"a"#, ""),
        (r#"let a = A { id: big() }"#, r#"a.id"#, ""),
        (r#""#, r#"BIG"#, ""),
        (r#""#, r#"SBIG"#, ""),
        (r#""#, r#"big()"#, ""),
        (r#"let p = mk()"#, r#"p.total()"#, ""),
        (r#""#, r#"P::fresh()"#, ""),
        (r#""#, r#"deep::far()"#, ""),
        (r#"let q = Q { v: big() }"#, r#"q.size()"#, ""),
        (r#""#, r#"same(big())"#, ""),
        (r#"let f = |a: int| a + 1"#, r#"f(big())"#, ""),
        (
            r#"let k = big()
    let f = || k"#,
            r#"f()"#,
            "",
        ),
        (r#"let b = Box::new(big())"#, r#"*b"#, ""),
        (r#""#, r#"(maybe() ?? 0)"#, ""),
        (r#""#, r#"maybe().unwrap_or(0)"#, ""),
        (r#""#, r#"tried().unwrap_or(0)"#, ""),
        (
            r#"let mut m = HashMap::new()
    m.insert("a", big())"#,
            r#"m.get("a").copied().unwrap_or(0)"#,
            "",
        ),
        (
            r#"let mut m: HashMap<string, int> = HashMap::new()
    m.insert("a", big())"#,
            r#"m["a"]"#,
            "",
        ),
        (r#"let xs = list()"#, r#"xs[0]"#, ""),
        (r#"let xs = [list()]"#, r#"xs[0][0]"#, ""),
        (r#"let ps = [mk()]"#, r#"ps[0].at"#, ""),
        (
            r#"let xs = list()"#,
            r#"xs.first().copied().unwrap_or(0)"#,
            "",
        ),
        (r#"let xs = list()"#, r#"xs.iter().sum::<int>()"#, ""),
        (
            r#"let xs = list()"#,
            r#"xs.iter().max().copied().unwrap_or(0)"#,
            "",
        ),
        (
            r#"let xs = list()"#,
            r#"xs.iter().fold(0, |a, b| a + b)"#,
            "",
        ),
        (r#"let v = if big() > 1 { big() } else { 0 }"#, r#"v"#, ""),
        (
            r#"let v = match maybe() { Some(k) => k, None => 0 }"#,
            r#"v"#,
            "",
        ),
        (
            r#"let v = { let k = big()
 k + 1 }"#,
            r#"v"#,
            "",
        ),
        (r#""#, r#"big().abs()"#, ""),
        (r#""#, r#"(big() + 1)"#, ""),
        (r#"let z = big()"#, r#"(-z)"#, ""),
        (
            r#"let mut c = 0
    c += big()"#,
            r#"c"#,
            "",
        ),
        (r#"let xs = list()"#, r#"xs.len()"#, ""),
        (r#"let s = "abc""#, r#"s.len()"#, ""),
        (
            r#"let k = big()
    let r = &k"#,
            r#"*r"#,
            "",
        ),
        (r#"let mut xs = list()"#, r#"xs.pop().unwrap_or(0)"#, ""),
        (r#"let xs: [int; 2] = [big(), 1]"#, r#"xs[0]"#, ""),
        (r#"for x in list() {"#, r#"x"#, r#"}"#),
        (
            r#"let mut i = 0
    while i < 1 {
 i += 1
 let x = list()[0]"#,
            r#"x"#,
            r#"}"#,
        ),
        (r#"if let Some(x) = maybe() {"#, r#"x"#, r#"}"#),
        (
            r#"match E::One(big()) { E::One(x) => {"#,
            r#"x"#,
            r#"} _ => {} }"#,
        ),
        (
            r#"match (E::Two { v: big() }) { E::Two { v } => {"#,
            r#"v"#,
            r#"} _ => {} }"#,
        ),
        (
            r#"match E::Three(big(), "a") { E::Three(x, _) => {"#,
            r#"x"#,
            r#"} _ => {} }"#,
        ),
        (
            r#"let mut m: HashMap<string, int> = HashMap::new()
    m.insert("a", big())
    for (k, v) in m.iter() {"#,
            r#"v"#,
            r#"}"#,
        ),
        (
            r#"for (i, x) in list().iter().enumerate() {"#,
            r#"x"#,
            r#"}"#,
        ),
        (r#"for p in [mk()] {"#, r#"p.at"#, r#"}"#),
        (r#"for (x, _s) in [two()] {"#, r#"x"#, r#"}"#),
        (r#"for x in 4294967296..4294967298 {"#, r#"x"#, r#"}"#),
        (
            r#"match tried() { Ok(x) => {"#,
            r#"x"#,
            r#"} Err(_) => {} }"#,
        ),
    ];
    let places = [
        r#"println("${low(@)}")"#,
        r#"let mut ws: Vec<i32> = []
    ws.push(@)
    println("${ws[0]}")"#,
        r#"let mut w: i32 = 1
    w += @
    println("${w}")"#,
        r#"let mut w: i32 = 1
    w = w + @
    println("${w}")"#,
        r#"let mut w: i32 = 1
    w = @ + w
    println("${w}")"#,
        r#"let w: i32 = @
    println("${w}")"#,
        r#"let w = W { w: @ }
    println("${w.w}")"#,
        r#"let mut w = W { w: 1 }
    w.w = @
    println("${w.w}")"#,
        r#"let k: i32 = 1
    let w: i32 = @ + k
    println("${w}")"#,
        r#"let ws: Vec<i32> = [1, @]
    println("${ws[1]}")"#,
        r#"let w: Option<i32> = Some(@)
    println("${w.unwrap_or(0)}")"#,
    ];
    let mut program = MANY.to_string();
    let mut cases = Vec::new();
    for (setup, value, close) in values {
        for place in places {
            let first = program.lines().count() + 1;
            program += &format!(
                "fn case{}(n: int) {{\n    {setup}\n    {}\n    {close}\n}}\n",
                cases.len(),
                place.replace('@', value)
            );
            cases.push((first..program.lines().count() + 1, value, place));
        }
    }
    program += "fn main() {}\n";
    let (_, out, err) = wj(&["check"], &program);
    let all = format!("{out}{err}");
    let mut refused = Vec::new();
    let mut lines = all.lines();
    while let Some(line) = lines.next() {
        if line.starts_with("error[WJ0003]")
            && (line.contains("expected `i32`, found `") || line.contains("does not fit in `i32`"))
        {
            let at = lines
                .next()
                .and_then(|l| l.trim().strip_prefix("--> main.wj:"))
                .and_then(|l| l.split(':').next()?.parse::<usize>().ok());
            refused.push(at.expect("every refusal has a place"));
        }
    }
    let missed: Vec<String> = cases
        .iter()
        .filter(|(l, _, _)| !refused.iter().any(|at| l.contains(at)))
        .map(|(_, value, place)| format!("{value}  in  {place}"))
        .collect();
    assert!(
        missed.is_empty(),
        "{} of {} are not refused:\n{}",
        missed.len(),
        cases.len(),
        missed.join("\n")
    );
}

#[test]
fn an_integer_that_may_not_fit_needs_a_cast() {
    all_at_once(
        &[
            ("fn low(n: u8) -> u8 { n }\nfn main() {\n    let n: int = 5\n    println(\"${low(n)}\")\n}\n", "expected `u8`, found `int` in argument of `low`"),
            ("struct S { a: u32 }\nfn mk(n: int) -> S { S { a: n + 1 } }\nfn main() { println(\"${mk(2).a}\") }\n", "expected `u32`, found `int` in field `a` of `S`"),
            ("fn f(n: int) -> int {\n    let small: i32 = n\n    small as int\n}\nfn main() { println(\"${f(2)}\") }\n", "expected `i32`, found `int` in initializer"),
            ("fn f(n: int) -> usize { n }\nfn main() { println(\"${f(2)}\") }\n", "expected `usize`, found `int` in return value"),
            ("fn f(xs: Vec<int>) -> i32 { xs.len() }\nfn main() { println(\"${f([1])}\") }\n", "expected `i32`, found `usize` in return value"),
            ("fn f(n: int) -> u8 {\n    let mut x: u8 = 0\n    x = n\n    x\n}\nfn main() { println(\"${f(2)}\") }\n", "expected `u8`, found `int` in assignment"),
            ("fn f(n: int) -> Vec<u8> { [1, n] }\nfn main() { println(\"${f(2).len()}\") }\n", "expected `u8`, found `int`"),
            ("use std::strings\nfn main() {\n    let k: int = 2\n    println(strings.substring(\"hello\", 0, k))\n}\n", "expected `usize`, found `int` in argument of `substring`"),
        ],
        refused_everywhere,
    );
}

/// The checker refused an `int` given to a `float`, and the build printed `2.5`.
#[test]
fn an_int_for_a_float_has_one_verdict() {
    all_at_once(
        &[
            ("fn half(x: float) -> float { x / 2.0 }\nfn main() {\n    let n: int = 5\n    println(\"${half(n)}\")\n}\n", "expected `float`, found `int` in argument of `half`"),
            ("struct P { x: f32 }\nfn main() {\n    let n: int = 5\n    let p = P { x: n }\n    println(\"${p.x}\")\n}\n", "found `int` in field `x` of `P`"),
        ],
        refused_everywhere,
    );
}

#[test]
fn a_constant_that_does_not_fit_is_refused_before_the_program_runs() {
    all_at_once(
        &[
            (
                "fn main() { println(\"${300 as u8}\") }\n",
                "300 does not fit in `u8`",
            ),
            (
                "fn main() { println(\"${-1 as usize}\") }\n",
                "-1 does not fit in `usize`",
            ),
            (
                "fn main() {\n    let a: u8 = 256\n    println(\"${a}\")\n}\n",
                "256 does not fit in `u8`",
            ),
            (
                "fn low(n: u8) -> u8 { n }\nfn main() { println(\"${low(300)}\") }\n",
                "300 does not fit in `u8`",
            ),
            (
                "const N: int = 1000\nfn main() { println(\"${(N / 2) as u8}\") }\n",
                "500 does not fit in `u8`",
            ),
            (
                "const N: int = 1000\nconst M: u8 = N as u8\nfn main() { println(\"${M}\") }\n",
                "1000 does not fit in `u8`",
            ),
            (
                "fn main() {\n    let n = 300\n    println(\"${n as u8}\")\n}\n",
                "300 does not fit in `u8`",
            ),
        ],
        refused_everywhere,
    );
}

#[test]
fn what_fits_is_left_alone() {
    let program = r#"const N: int = 100
const M: u8 = N as u8
const K: usize = (N * 2) as usize
struct S { a: u64, b: i32, c: usize }
fn low(n: u8) -> u8 { n }
fn main() {
    let xs = [3, 1, 2]
    let mut best = 0
    for i in 0..xs.len() {
        if xs[i] > xs[best] { best = i }
    }
    let s = S { a: 5, b: 7, c: xs.len() }
    let total: int = xs.len()
    let u: uint = xs.len()
    let n = 200
    println("${best} ${s.a} ${s.b as int + 1} ${s.c} ${total} ${u} ${xs.len() - 1}")
    println("${low(n as u8)} ${n as i32} ${(n - 201) as i8} ${n as usize} ${'a' as u8} ${(n & 255) as u8}")
    println("${low(255)} ${M} ${K} ${low(N as u8)} ${u8::MAX as int} ${18446744073709551615 as u64}")
}
"#;
    let (code, out, err) = wj(&["run", "--verify", "--no-lint"], program);
    assert_eq!(
        out, "0 5 8 3 3 3 2\n200 200 -1 200 97 200\n255 100 200 100 255 18446744073709551615\n",
        "{err}"
    );
    assert!(code == Some(0) && err.contains("wj verify: OK"), "{err}");
}

#[test]
fn wj_fix_writes_the_cast() {
    let d = tempfile::tempdir().unwrap();
    let main = d.path().join("main.wj");
    std::fs::write(&main, "fn low(n: u8) -> u8 { n }\nfn main() {\n    let n: int = 5\n    println(\"${n} ${low(n)}\")\n    println(\"${low(n + 1)} ${low((n - 1) * 2)}\")\n}\n").unwrap();
    let o = wj_in(d.path(), &["fix"]);
    let fixed = std::fs::read_to_string(&main).unwrap();
    assert!(
        fixed.contains("${n} ${low(n as u8)}")
            && fixed.contains("${low((n + 1) as u8)} ${low(((n - 1) * 2) as u8)}"),
        "{fixed}\n{}{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    let o = wj_in(d.path(), &["check"]);
    assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
}

/// What a package declares counts as the program's own declarations do: the check passed these, and the interpreter gave
/// the package's `u8` a 300.
#[test]
fn a_call_into_another_package_needs_the_cast_too() {
    let d = tempfile::tempdir().unwrap();
    let write = |file: &str, text: &str| {
        let path = d.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "paints/wj.toml",
        "[package]\nname = \"wj-paints\"\nversion = \"0.1.0\"\n",
    );
    write("paints/src/lib.wj", "pub struct Pixel { pub level: u8 }\npub fn paint(level: u8) -> int { level as int }\nimpl Pixel {\n    pub fn at(self, level: u8) -> Pixel { Pixel { level: level } }\n}\n");
    write("app/wj.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nwj-paints = { path = \"../paints\" }\n");
    write(
        "app/main.wj",
        "use wj_paints::paint\nuse wj_paints::Pixel\nfn main() {\n    let n = \"300\".parse::<int>().unwrap_or(0)\n    println(\"${paint(n)} ${wj_paints::paint(n)}\")\n    let p = Pixel { level: n }\n    println(\"${p.at(n).level}\")\n}\n",
    );
    for args in [&["check"][..], &["run", "--compiled", "--no-lint"]] {
        let o = wj_in(&d.path().join("app"), args);
        let all = format!("{}{}", text(&o.stdout), text(&o.stderr));
        for slot in [
            "in argument of `paint`",
            "in argument of `wj_paints::paint`",
            "in field `level` of `Pixel`",
            "in argument of `at`",
        ] {
            assert!(
                o.status.code() == Some(1)
                    && all.contains(&format!("expected `u8`, found `int` {slot}")),
                "{args:?} {slot}:\n{all}"
            );
        }
    }
}

/// The optimizer still works on a file that has a checked cast: the bounded counter loses its overflow check.
#[test]
fn a_checked_cast_leaves_the_rest_of_the_file_optimized() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("main.wj"),
        "fn low(n: int) -> u8 { n as u8 }\nfn main() {\n    let xs = [1, 2, 3]\n    let mut i = 0\n    while i < xs.len() {\n        println(\"${low(xs[i])}\")\n        i += 1\n    }\n}\n",
    )
    .unwrap();
    let built = wj_in(
        dir.path(),
        &["build", "--no-cargo", "--no-lint", "-o", "out"],
    );
    let rust = std::fs::read_to_string(dir.path().join("out/main.rs"))
        .unwrap_or_else(|e| panic!("{e}: {}", text(&built.stderr)));
    assert!(rust.contains("wj_as::<u8, _>(n)"), "{rust}");
    assert!(rust.contains("i.wrapping_add(1)"), "{rust}");
}

/// Go and JavaScript check the same casts.
#[test]
fn the_portable_backends_check_casts_too() {
    let first = "fn low(n: int) -> u8 { n as u8 }\nfn main() {\n    println(\"${low(255)} ${low(7) as int}\")\n";
    let casts = [
        ("low(300)", "300 does not fit in `u8`"),
        (
            "Odd { n: 0 - 1 }.len() as usize",
            "-1 does not fit in `usize`",
        ),
        (
            "Odd { n: 1 }.count() as int",
            "18446744073709551615 does not fit in `int`",
        ),
    ];
    for (target, runner) in [("go", "go"), ("js", "node")] {
        if Command::new(runner)
            .arg(if runner == "go" {
                "version"
            } else {
                "--version"
            })
            .output()
            .is_err()
        {
            continue;
        }
        for (cast, message) in casts {
            let program = format!("{ODD}{first}    println(\"${{{cast}}}\")\n}}\n");
            let (code, out, err) = wj(&["run", "--no-lint", "--target", target], &program);
            assert!(
                code != Some(0) && out.contains("255 7\n"),
                "{target}: {out}{err}"
            );
            assert!(
                format!("{out}{err}").contains(message),
                "{target}: {out}{err}"
            );
        }
    }
}

/// The position `index_of` gives is a `usize` for the checker as in both engines, and a default below zero makes it an `int`.
#[test]
fn a_position_in_a_list_is_a_usize_and_its_default_keeps_its_value() {
    let program = "fn main() {\n    let v = [3, 1, 2]\n    let a: usize = v.index_of(2).unwrap_or(9)\n    let b = v.index_of(7).unwrap_or(9)\n    \
let c: int = v.index_of(7).unwrap_or(9)\n    let d: int = v.index_of(7) ?? 9\n    let e = v.index_of(7).unwrap_or(0 - 1)\n    \
let f = v.index_of(7) ?? -1\n    let g = match v.index_of(1) { Some(i) => i, None => 9 }\n    println(\"${a} ${b} ${c} ${d} ${e} ${f} ${g} ${v[g]}\")\n}\n";
    for args in [&["check"][..], &["run", "--interpret", "--no-lint"], &["run", "--compiled", "--no-lint"]] {
        let (code, out, err) = wj(args, program);
        assert_eq!(code, Some(0), "{args:?}\n{out}{err}");
        assert!(args == ["check"] || out == "2 9 9 9 -1 -1 1 1\n", "{args:?}\n{out}{err}");
    }
}

const MANY: &str = r#"use std::collections::HashMap
type Id = int
const BIG: int = 4294967297
static SBIG: int = 4294967297
struct P { at: int, tags: Vec<int>, inner: Q, pair: (int, string) }
struct Q { v: int }
struct A { id: Id }
struct G<T> { v: T }
enum E { One(int), Two { v: int }, Three(int, string) }
trait Sized2 { fn size(self) -> int }
impl Sized2 for Q { fn size(self) -> int { self.v } }
impl P { fn total(self) -> int { self.at } fn fresh() -> int { big() } }
mod deep { pub fn far() -> int { "4294967297".parse::<int>().unwrap_or(0) } }
fn big() -> int { "4294967297".parse::<int>().unwrap_or(0) }
fn mk() -> P { P { at: big(), tags: [big()], inner: Q { v: big() }, pair: (big(), "a") } }
fn same<T>(x: T) -> T { x }
fn maybe() -> Option<int> { Some(big()) }
fn tried() -> Result<int, string> { Ok(big()) }
fn two() -> (int, string) { (big(), "b") }
fn list() -> Vec<int> { [big(), 1] }
fn low(n: i32) -> i32 { n }
struct W { w: i32 }
"#;
