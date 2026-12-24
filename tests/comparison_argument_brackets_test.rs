//! `x.cmp(v)` and `x.partial_cmp(v)` take `v` by reference in Rust. The generated borrow covers the whole of `v`, also
//! where `v` is a calculation or a conversion: `b.at.cmp(a.at * k)` is `b.at.cmp(&(a.at * k))`.

use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const PROGRAM: &str = r#"use std::cmp::Ordering

struct Ev { at: int, name: string }

fn main() {
    let k = -1
    let mut evs = [Ev { at: 2, name: "b" }, Ev { at: 3, name: "c" }, Ev { at: 1, name: "a" }]
    evs.sort_by(|a, b| (b.at * 2).cmp(a.at * 2))
    for e in evs { println("${e.name}") }
    let x: int = 5
    let e = Ev { at: 2, name: "z" }
    println("${x.cmp(e.at * k) == Ordering::Greater}")
    println("${x.cmp((e.at + 1) * 2) == Ordering::Less}")
    println("${x.cmp(&(e.at + 3)) == Ordering::Equal}")
    println("${x.cmp(e.at) == Ordering::Greater}")
    let f = 2.5
    println("${f.partial_cmp(e.at as float * 2.0) == Some(Ordering::Less)}")
    println("${f.partial_cmp(e.at as float) == Some(Ordering::Greater)}")
}
"#;

// Must-fail: put `format!("&{}", args[0])` back into `lower_option_default_and_cmp` and the compiled run is refused.
#[test]
fn a_calculation_compared_with_cmp_keeps_its_brackets() {
    let d = TempDir::new().expect("tempdir");
    let main = d.path().join("main.wj");
    std::fs::write(&main, PROGRAM).expect("write");
    for engine in ["--interpret", "--compiled"] {
        let o = Command::new(WJ).args(["run", engine, "--no-lint"]).arg(&main).current_dir(d.path()).output().expect("wj");
        assert!(o.status.success(), "{engine}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8_lossy(&o.stdout), "c\nb\na\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\n", "{engine}");
    }
}
