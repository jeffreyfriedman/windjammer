//! `map.get(key) ?? []`, compiled as it runs interpreted: the stored value is borrowed and the default is a value of its own,
//! so the stored value is copied.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::Command;

fn run(d: &Scratch, engine: &str) -> (String, Option<i32>) {
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", engine, "--no-lint", "main.wj"])
        .current_dir(&**d)
        .env_remove("WJ_AGENT")
        .env_remove("WJ_ERROR_FORMAT")
        .env_remove("WJ_PROGRESS")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    (format!("{}{}", String::from_utf8_lossy(&o.stdout), if o.status.success() { "" } else { &err }), o.status.code())
}

fn both_engines_print(name: &str, main: &str, expected: &str) {
    let d = Scratch::new(name);
    std::fs::write(d.join("main.wj"), main).unwrap();
    for engine in ["--interpret", "--compiled"] {
        assert_eq!(run(&d, engine), (expected.to_string(), Some(0)), "{name} {engine}");
    }
}

/// A list, as reported.
#[test]
fn a_missing_list_is_an_empty_one() {
    both_engines_print(
        "n44",
        r##"use std::collections::HashMap

fn friends(graph: HashMap<string, Vec<string>>, name: string) -> Vec<string> { graph.get(name) ?? [] }

fn main() {
    let mut graph: HashMap<string, Vec<string>> = HashMap::new()
    graph.insert("ann", ["bob"])
    println("${friends(graph, "ann").len()} ${friends(graph, "zed").len()}")
}
"##,
        "1 0\n",
    );
}

/// Numbers, text, structs, lists, a variable or a parameter as the default, and `first()`; in a `let`, a loop and a result.
#[test]
fn every_kind_of_default() {
    both_engines_print(
        "c1",
        r##"use std::collections::HashMap

struct Pt { x: int, y: int }

fn count(m: HashMap<string, int>, k: string) -> int { m.get(k) ?? 0 }
fn name(m: HashMap<string, string>, k: string) -> string { m.get(k) ?? "none" }
fn pt(m: HashMap<string, Pt>, k: string) -> Pt { m.get(k) ?? Pt { x: 0, y: 1 } }
fn rows(m: HashMap<string, Vec<int>>, k: string, d: Vec<int>) -> Vec<int> { m.get(k) ?? d }
fn first(v: Vec<Vec<int>>) -> Vec<int> { v.first() ?? [7] }

fn main() {
    let mut a: HashMap<string, int> = HashMap::new()
    a.insert("k", 3)
    println("${count(a, "k")} ${count(a, "z")}")
    let mut b: HashMap<string, string> = HashMap::new()
    b.insert("k", "v")
    println("${name(b, "k")} ${name(b, "z")}")
    let mut c: HashMap<string, Pt> = HashMap::new()
    c.insert("k", Pt { x: 5, y: 6 })
    println("${pt(c, "k").x} ${pt(c, "z").y}")
    let mut d: HashMap<string, Vec<int>> = HashMap::new()
    d.insert("k", [1, 2])
    println("${rows(d, "k", [4]).len()} ${rows(d, "z", [4]).len()}")
    println("${first([[1, 2]]).len()} ${first([]).len()}")
    let l = d.get("k") ?? []
    println("${l.len()}")
    for x in d.get("k") ?? [] { println("${x}") }
    let u = d.get("q").unwrap_or([])
    println("${u.len()}")
    let w = d.get("q").unwrap_or([9, 9])
    println("${w.len()}")
}
"##,
        "3 0\nv none\n5 1\n2 1\n2 1\n2\n1\n2\n0\n2\n",
    );
}
