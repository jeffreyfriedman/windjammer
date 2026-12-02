#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
    feature = "integration_tests",
))]

//! WJ0210: a `for` loop over a value whose declared type has no iteration protocol
//! (src/check/for_iterable.rs). Positives: `wj check` and `wj build` reject. Negatives: every iterable kind, and every
//! value whose type is not declared, is accepted by `wj check`.

use std::fs;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn wj(args: &[&str], file: &std::path::Path) -> std::process::Output {
    Command::new(WJ).env("NO_COLOR", "1").args(args).arg(file).output().unwrap()
}

fn write(dir: &tempfile::TempDir, name: &str, src: &str) -> std::path::PathBuf {
    let f = dir.path().join(format!("{}.wj", name.replace([' ', '/', '`'], "_")));
    fs::write(&f, src).unwrap();
    f
}

fn text(o: &std::process::Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

const TYPES: &str = "pub struct Point {\n    pub x: int,\n}\n\nimpl Point {\n    pub fn origin() -> Point {\n        Point { x: 0 }\n    }\n    pub fn make() -> Self {\n        Point { x: 1 }\n    }\n}\n\npub enum Mode {\n    Fast,\n    Slow,\n}\n\nfn start() -> Point {\n    Point { x: 2 }\n}\n";

fn positives() -> Vec<(&'static str, String)> {
    let body = |b: &str| format!("{TYPES}\nfn main() {{\n{b}\n}}\n");
    vec![
        ("std Instant call", "use std::time\n\nfn main() {\n    for x in Instant::now() {\n        println(\"${x}\")\n    }\n}\n".to_string()),
        ("std Duration call", body("    for x in Duration::from_secs(1) {\n        println(\"${x}\")\n    }")),
        ("int literal", body("    for i in 5 {\n        println(\"${i}\")\n    }")),
        ("float literal", body("    for i in 2.5 {\n        println(\"${i}\")\n    }")),
        ("project struct literal", body("    for p in Point { x: 1 } {\n        println(\"${p}\")\n    }")),
        ("project assoc call", body("    for p in Point::origin() {\n        println(\"${p}\")\n    }")),
        ("project assoc call returning Self", body("    for p in Point::make() {\n        println(\"${p}\")\n    }")),
        ("project fn call", body("    for p in start() {\n        println(\"${p}\")\n    }")),
        ("let annotated int", body("    let n: int = 3\n    for i in n {\n        println(\"${i}\")\n    }")),
        ("let from fn", body("    let p = start()\n    for q in p {\n        println(\"${q}\")\n    }")),
        ("int parameter", "fn go(n: int) {\n    for i in n {\n        println(\"${i}\")\n    }\n}\n\nfn main() {\n    go(3)\n}\n".to_string()),
        ("reference to struct parameter", format!("{TYPES}\nfn go(p: &Point) {{\n    for i in p {{\n        println(\"${{i}}\")\n    }}\n}}\n\nfn main() {{\n    go(&start())\n}}\n")),
        ("enum parameter", format!("{TYPES}\nfn go(m: Mode) {{\n    for i in m {{\n        println(\"${{i}}\")\n    }}\n}}\n\nfn main() {{\n    go(Mode::Fast)\n}}\n")),
        ("bool parameter", "fn go(b: bool) {\n    for i in b {\n        println(\"${i}\")\n    }\n}\n\nfn main() {\n    go(true)\n}\n".to_string()),
        ("inside an impl method", format!("{TYPES}\nimpl Point {{\n    fn each(self, count: int) {{\n        for i in count {{\n            println(\"${{i}} ${{self.x}}\")\n        }}\n    }}\n}}\n\nfn main() {{\n    let p = Point {{ x: 1 }}\n    p.each(2)\n}}\n")),
    ]
}

fn negatives() -> Vec<(&'static str, String)> {
    let body = |b: &str| format!("{TYPES}\nfn main() {{\n{b}\n}}\n");
    vec![
        ("list", body("    let v = [1, 2, 3]\n    for x in v {\n        println(\"${x}\")\n    }")),
        ("vec parameter", "fn go(v: Vec<int>) {\n    for x in v {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go([1])\n}\n".to_string()),
        ("array parameter", "fn go(v: [int; 2]) {\n    for x in v {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go([1, 2])\n}\n".to_string()),
        ("reference to list", "fn go(v: &Vec<int>) {\n    for x in v {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go(&[1])\n}\n".to_string()),
        ("map parameter", "fn go(m: HashMap<string, int>) {\n    for (k, v) in m {\n        println(\"${k} ${v}\")\n    }\n}\n\nfn main() {\n    go({})\n}\n".to_string()),
        ("set parameter", "fn go(s: HashSet<int>) {\n    for x in s {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go(HashSet::new())\n}\n".to_string()),
        ("range", body("    for i in 0..3 {\n        println(\"${i}\")\n    }")),
        ("inclusive range", body("    for i in 0..=3 {\n        println(\"${i}\")\n    }")),
        ("range with an int bound variable", body("    let n: int = 3\n    for i in 0..n {\n        println(\"${i}\")\n    }")),
        ("string chars", body("    let s = \"abc\"\n    for c in s.chars() {\n        println(\"${c}\")\n    }")),
        ("string parameter", "fn go(s: string) {\n    for c in s {\n        println(\"${c}\")\n    }\n}\n\nfn main() {\n    go(\"abc\")\n}\n".to_string()),
        ("iterator from iter()", body("    let v = [1, 2]\n    for x in v.iter() {\n        println(\"${x}\")\n    }")),
        ("iterator parameter", "fn go(it: Iterator<int>) {\n    for x in it {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go([1].iter())\n}\n".to_string()),
        ("option parameter", "fn go(o: Option<int>) {\n    for x in o {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go(Some(1))\n}\n".to_string()),
        ("user type implementing Iterator", format!("{TYPES}\npub struct Count {{\n    pub n: int,\n}}\n\nimpl Iterator for Count {{\n    type Item = int\n    fn next(self) -> Option<int> {{\n        None\n    }}\n}}\n\nfn main() {{\n    let c = Count {{ n: 0 }}\n    for x in c {{\n        println(\"${{x}}\")\n    }}\n}}\n")),
        ("user type with an iteration method", "pub struct Bag {\n    pub items: Vec<int>,\n}\n\nimpl Bag {\n    pub fn into_iter(self) -> Vec<int> {\n        self.items\n    }\n}\n\nfn go(b: Bag) {\n    for x in b {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go(Bag { items: [1] })\n}\n".to_string()),
        ("fn returning a list", "fn nums() -> Vec<int> {\n    [1, 2]\n}\n\nfn main() {\n    for x in nums() {\n        println(\"${x}\")\n    }\n}\n".to_string()),
        ("struct field list", "pub struct Bag {\n    pub items: Vec<int>,\n}\n\nfn go(b: Bag) {\n    for x in b.items {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go(Bag { items: [1] })\n}\n".to_string()),
        ("generic parameter", "fn go<T>(v: T) {\n    for x in v {\n        println(\"${x}\")\n    }\n}\n\nfn main() {\n    go([1])\n}\n".to_string()),
        ("unknown method result", body("    let p = start()\n    for x in p.parts() {\n        println(\"${x}\")\n    }")),
        ("rebound name is not judged", body("    let n: int = 3\n    let n = [1, 2]\n    for x in n {\n        println(\"${x}\")\n    }")),
        ("user type named Instant", "pub struct Instant {\n    pub v: Vec<int>,\n}\n\nimpl Instant {\n    pub fn now() -> Vec<int> {\n        [1]\n    }\n}\n\nfn main() {\n    for x in Instant::now() {\n        println(\"${x}\")\n    }\n}\n".to_string()),
    ]
}

#[test]
fn check_rejects_a_loop_over_a_declared_non_iterable_type() {
    let dir = tempfile::tempdir().unwrap();
    for (name, src) in positives() {
        let f = write(&dir, name, &src);
        let out = wj(&["check", "--json"], &f);
        let t = text(&out);
        assert!(!out.status.success() && t.contains("\"code\": \"WJ0210\""), "{name}: wj check must report WJ0210:\n{t}");
    }
}

#[test]
fn check_accepts_every_iterable_kind_and_every_unknown_type() {
    let dir = tempfile::tempdir().unwrap();
    for (name, src) in negatives() {
        let f = write(&dir, name, &src);
        let t = text(&wj(&["check", "--json"], &f));
        assert!(!t.contains("WJ0210"), "{name}: false positive:\n{t}\n{src}");
    }
}

#[test]
fn build_stops_before_generating_code() {
    let dir = tempfile::tempdir().unwrap();
    let (name, src) = positives().remove(0);
    let f = write(&dir, name, &src);
    let out_dir = dir.path().join("out");
    let out = Command::new(WJ).env("NO_COLOR", "1").args(["build", "--no-cargo"]).arg(&f).arg("-o").arg(&out_dir).output().unwrap();
    let t = text(&out);
    assert!(!out.status.success() && t.contains("WJ0210"), "wj build must stop with WJ0210:\n{t}");
}
