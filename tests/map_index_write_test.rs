//! Writing through `map[key]`. `map[key] = v` was `*map.index(key) = v` in the generated Rust, which no map allows, and the
//! interpreter stopped when the key was new. It inserts now; a write inside a stored value needs the key to be there.

use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(mode: &str, program: &str) -> (bool, String, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("prog.wj"), program).unwrap();
    let o = Command::new(WJ).args(["run", mode, "prog.wj"]).current_dir(dir.path()).output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn prints(program: &str, expected: &str) {
    for mode in ["--interpret", "--compiled"] {
        let (ok, out, err) = run(mode, program);
        assert!(ok, "{mode}: the program failed: {err}");
        assert_eq!(out, expected, "{mode}: {err}");
    }
}

#[test]
fn an_assignment_adds_a_new_key_and_replaces_an_old_one() {
    prints(
        r#"use std::collections::HashMap
use std::collections::BTreeMap

struct Point { x: int, y: int }

fn set(counts: HashMap<string, int>, name: string) {
    counts[name] = name.len() as int
    counts["${name}!"] = counts[name] + 1
}

fn main() {
    let mut m: HashMap<string, int> = HashMap::new()
    m["a"] = 1
    m["a"] = 2
    let key = "b"
    m[key] = 3
    set(m, key)
    println("${m["a"]} ${m[key]} ${m["b!"]} ${m.len()} ${key}")
    let mut names: BTreeMap<int, string> = BTreeMap::new()
    let first = "one"
    names[1] = first
    names[1 + 1] = "two"
    names[3] = names[1]
    println("${names[1]} ${names[2]} ${names[3]} ${first}")
    let mut small: HashMap<char, u8> = HashMap::new()
    for c in "hello".chars() { small[c] = 7 }
    println("${small.len()} ${small['l']}")
    let mut points: HashMap<(int, int), Point> = HashMap::new()
    let at = (1, 2)
    points[at] = Point { x: 5, y: 6 }
    println("${points[at].x + points[(1, 2)].y} ${at.0}")
    let mut lists: HashMap<string, Vec<int>> = HashMap::new()
    lists["k"] = [1, 2]
    lists["none"] = []
    println("${lists["k"].len()} ${lists["none"].len()}")
}
"#,
        "2 1 2 3 b\none two one one\n4 7\n11 1\n2 0\n",
    );
}

#[test]
fn a_value_in_a_map_is_changed_in_place() {
    prints(
        r#"use std::collections::HashMap

struct Account { total: int, tags: Vec<string> }

impl Account {
    fn pay(self, n: int) { self.total -= n }
}

struct Bank { accounts: HashMap<string, Account>, hits: HashMap<int, int> }

impl Bank {
    fn hit(self, name: string, day: int) {
        self.accounts[name].total += 5
        self.accounts[name].tags.push("x")
        self.accounts[name].pay(1)
        if !self.hits.contains_key(day) { self.hits[day] = 0 }
        self.hits[day] += 1
        self.hits[day] = self.hits[day] * 2
    }
}

fn main() {
    let mut b = Bank { accounts: HashMap::new(), hits: HashMap::new() }
    b.accounts["a"] = Account { total: 1, tags: [] }
    b.hit("a", 3)
    b.hit("a", 3)
    println("${b.accounts["a"].total} ${b.accounts["a"].tags.len()} ${b.hits[3]}")
    let mut g: HashMap<string, HashMap<string, Vec<int>>> = HashMap::new()
    g["o"] = HashMap::new()
    g["o"]["i"] = [1]
    g["o"]["i"].push(2)
    g["o"]["i"][0] = 9
    println("${g["o"]["i"].len()} ${g["o"]["i"][0]}")
    let mut t: HashMap<string, string> = HashMap::new()
    t["a"] = "x"
    t["b"] = "y"
    t["a"] += "z"
    t["a"] += t["b"]
    t["b"] = t["a"] + t["b"]
    println("${t["a"]} ${t["b"]}")
}
"#,
        "9 2 6\n2 9\nxzy xzyy\n",
    );
}

/// The value is computed first, then the key, as for `list[i()] = v()`.
#[test]
fn the_value_comes_before_the_key() {
    prints(
        r#"use std::collections::HashMap

fn say(name: string, n: int) -> int {
    println(name)
    n
}

fn main() {
    let mut m: HashMap<int, int> = HashMap::new()
    m[say("key", 1)] = say("value", 2)
    let mut v = [0, 0]
    v[say("position", 1) as usize] = say("item", 2)
    println("${m[1]} ${v[1]}")
}
"#,
        "value\nkey\nitem\nposition\n2 2\n",
    );
}

#[test]
fn changing_the_value_of_a_missing_key_stops_the_program() {
    for change in ["m[\"b\"] += 1", "l[\"b\"].push(1)"] {
        let program = format!("use std::collections::HashMap\n\nfn main() {{\n    let mut m: HashMap<string, int> = HashMap::new()\n    m[\"a\"] = 1\n    let mut l: HashMap<string, Vec<int>> = HashMap::new()\n    l[\"a\"] = [m[\"a\"]]\n    {change}\n    println(\"not reached ${{m.len()}} ${{l.len()}}\")\n}}\n");
        for mode in ["--interpret", "--compiled"] {
            let (ok, out, err) = run(mode, &program);
            assert!(!ok && out.is_empty() && err.contains("key not found in map"), "{change} {mode}: {out}{err}");
        }
    }
}
