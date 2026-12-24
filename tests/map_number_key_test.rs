//! `map[key]` with a number for a key, in both engines: the key has the map's key type, it isn't a position in a list.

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

/// A key that is worked out in place, as reported.
#[test]
fn a_key_that_is_a_sum() {
    both_engines_print(
        "n47",
        r##"use std::collections::HashMap

fn main() {
    let mut dist: HashMap<int, int> = HashMap::new()
    dist.insert(0, 5)
    let cols = 3
    let r = 0
    let c = 0
    let here = dist[r * cols + c]
    if !dist.contains_key(r * cols + 1) { dist.insert(r * cols + 1, here + 1) }
    println("${dist[1]}")
}
"##,
        "6\n",
    );
}

/// Negative keys, casts, conditions, text put together, and a variable that is only used as a key.
#[test]
fn every_kind_of_key() {
    both_engines_print(
        "k1",
        r##"use std::collections::HashMap

fn at(m: HashMap<int, int>, r: int, c: int) -> int { m[r * 3 + c] }

fn main() {
    let mut m: HashMap<int, int> = HashMap::new()
    m.insert(-4, 1)
    m.insert(4, 2)
    let a: i32 = 4
    println("${m[a as int]} ${m[-4]} ${m[0 - 4]} ${at(m, 1, 1)}")
    println("${m[4]}")
    let mut s: HashMap<string, int> = HashMap::new()
    s.insert("ab", 5)
    let p = "a"
    println("${s[p + "b"]}")
    let mut b: HashMap<bool, int> = HashMap::new()
    b.insert(true, 6)
    println("${b[a > 2 && a < 9]}")
}
"##,
        "2 1 1 2\n2\n5\n6\n",
    );
    both_engines_print(
        "k3",
        r##"use std::collections::HashMap

fn main() {
    let mut m: HashMap<int, int> = HashMap::new()
    m.insert(-4, 1)
    let z = 0
    println("${m[z - 4]}")
}
"##,
        "1\n",
    );
    both_engines_print(
        "k4",
        r##"use std::collections::HashMap

fn main() {
    let mut m: HashMap<int, int> = HashMap::new()
    m.insert(4, 1)
    let k = 4
    println("${m[k]}")
}
"##,
        "1\n",
    );
}

/// The key type of `count_by` and `tally` is the item's or the closure's own.
#[test]
fn keys_of_counted_lists() {
    both_engines_print(
        "counted",
        r##"fn main() {
    let by_len = ["a", "bb", "cc", "d", "eee"].count_by(|w| w.len())
    println("${by_len[&1]} ${by_len[3]}")
    let t = [3, 1, 3, 3].tally()
    println("${t[&3]} ${t[&1]} ${t[1]}")
    let u = [-1, -1, 5].tally()
    println("${u[-1]}")
}
"##,
        "2 1\n3 1 1\n2\n",
    );
}
