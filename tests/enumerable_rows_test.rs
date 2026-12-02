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
))]

//! The enumerable family (`group_by`, `sorted`, `sum_by`, ...) and the keyed std methods it relies on (`sort_by_key`,
//! `min_by_key`, `max_by_key`, `partition`) are rows of `trait Enumerable` in `std/enumerable.wji`, which `Vec`,
//! `Iterator`, `HashSet` and `HashMap` adapt to. A program's own type with methods of those names keeps its own on
//! every backend, and a shape Go has no helper for is refused with the row's reason.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;
use windjammer::stdlib_surface::enumerable::METHODS;
use windjammer::stdlib_surface::lowering::{CoreType, LoweringTable};
use windjammer::typing::core_surface::CoreSurface;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn wj_build(dir: &Path, target: &str, src: &str) -> Result<(), String> {
    let f = dir.join("p.wj");
    fs::write(&f, src).unwrap();
    let out = dir.join("out");
    let r = Command::new(WJ).args(["build", "--no-cargo", "-t", target, "-o"]).arg(&out).arg(&f).current_dir(dir).output().unwrap();
    if r.status.success() {
        Ok(())
    } else {
        Err(format!("{}{}", String::from_utf8_lossy(&r.stdout), String::from_utf8_lossy(&r.stderr)))
    }
}

fn tool_missing(tool: &str) -> bool {
    let missing = Command::new(tool).arg("version").output().or_else(|_| Command::new(tool).arg("--version").output()).is_err();
    if missing {
        println!("CONFORMANCE-SKIP: {tool} not installed");
    }
    missing
}

/// Build `src` for `target` and run it; `None` when the target's toolchain is missing.
fn run(target: &str, src: &str) -> Option<String> {
    let tool = match target {
        "rust" => "rustc",
        "go" => "go",
        _ => "node",
    };
    if tool_missing(tool) {
        return None;
    }
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    wj_build(dir, target, src).unwrap_or_else(|e| panic!("{target}: wj build failed: {e}"));
    let out = dir.join("out");
    let ran = match target {
        "rust" => {
            let rs = fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|x| x == "rs")).expect("no .rs emitted");
            let bin = dir.join("bin");
            let c = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(&rs).output().unwrap();
            assert!(c.status.success(), "rustc: {}\n{}", String::from_utf8_lossy(&c.stderr), fs::read_to_string(&rs).unwrap_or_default());
            Command::new(&bin).output().unwrap()
        }
        "go" => {
            let c = Command::new("go").args(["build", "-o", "prog", "."]).current_dir(&out).output().unwrap();
            assert!(c.status.success(), "go build: {}\n{}", String::from_utf8_lossy(&c.stderr), fs::read_to_string(out.join("main.go")).unwrap_or_default());
            Command::new(out.join("prog")).current_dir(&out).output().unwrap()
        }
        _ => Command::new("node").arg("main.mjs").current_dir(&out).output().unwrap(),
    };
    assert!(ran.status.success(), "{target}: run failed: {}", String::from_utf8_lossy(&ran.stderr));
    Some(String::from_utf8_lossy(&ran.stdout).to_string())
}

fn agrees_everywhere(src: &str, want: &str) {
    for target in ["rust", "go", "javascript"] {
        if let Some(out) = run(target, src) {
            assert_eq!(out, want, "{target}");
        }
    }
}

fn table() -> LoweringTable {
    let s = CoreSurface::parse_sources(
        &fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("std/rust_core.wji")).unwrap(),
        &fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("std/enumerable.wji")).unwrap(),
    );
    LoweringTable::from_declarations(&s.declared_traits()).expect("lowering table")
}

/// The rows are exactly the enumerable surface plus the four keyed std methods: a method added to one and not the
/// other would lower on Rust and not on Go/JavaScript (or the reverse).
#[test]
fn the_rows_are_the_enumerable_surface_and_the_keyed_std_methods() {
    let t = table();
    let mut rows: Vec<&str> = t.rows().filter(|(ct, _)| *ct == CoreType::Enumerable).map(|(_, r)| r.name.as_str()).collect();
    rows.sort_unstable();
    let mut want: Vec<&str> = METHODS.iter().map(|m| m.name).chain(["sort_by_key", "min_by_key", "max_by_key", "partition"]).collect();
    want.sort_unstable();
    want.dedup();
    assert_eq!(rows, want);
}

#[test]
fn a_user_type_with_enumerable_method_names_keeps_its_own_methods() {
    let src = r#"
struct Bag {
    n: i64,
}

impl Bag {
    fn group_by(self, k: i64) -> i64 {
        self.n * k
    }

    fn sorted(self) -> i64 {
        self.n + 100
    }

    fn sum_by(self, a: i64, b: i64) -> i64 {
        self.n + a + b
    }

    fn tally(self) -> i64 {
        7
    }

    fn min_by_key(self, k: i64) -> i64 {
        self.n - k
    }

    fn to_list(self) -> i64 {
        self.n * 2
    }
}

fn main() {
    let b = Bag { n: 5 }
    println("${b.group_by(3)} ${b.sorted()} ${b.sum_by(1, 2)} ${b.tally()} ${b.min_by_key(1)} ${b.to_list()}")
}
"#;
    agrees_everywhere(src, "15 105 8 7 4 10\n");
}

/// Every row's behaviour on every backend: a row dropped or with a corrupted template fails here.
#[test]
fn the_enumerable_rows_run_alike_on_every_backend() {
    let src = r#"
fn main() {
    let v: Vec<i64> = [3, 1, 2, 1]
    let g = v.group_by(|x| x % 2).len()
    let c = v.count_by(|x| x % 2).len()
    let t = v.tally().len()
    let f = v.frequencies().len()
    let s = v.sum_by(|x| x * 10)
    let u = v.unique().len()
    let ub = v.unique_by(|x| x % 2).len()
    let cb = v.chunk_by(|x| x % 2).len()
    let es = v.each_slice(3).len()
    let (big, small) = v.partition_by(|x| x > 1)
    let isp = v.intersperse(0).len()
    let w: Vec<i64> = [10, 20]
    let z = v.zip_with(w, |a, b| a + b).len()
    let ix: usize = v.index_of(2).unwrap_or(9)
    let so = v.sorted().get(0).unwrap_or(0)
    let sk = v.sorted_by_key(|x| 0 - x).get(0).unwrap_or(0)
    let skd = v.sorted_by_key_desc(|x| x * 2).get(3).unwrap_or(0)
    let tl = v.to_list().len()
    println("${g} ${c} ${t} ${f} ${s} ${u} ${ub} ${cb} ${es} ${big.len()}${small.len()} ${isp} ${z} ${ix} ${so} ${sk} ${skd} ${tl}")
    let mut m: Vec<i64> = [3, 1, 2]
    m.sort_by_key(|x| x * 2)
    let mut d: Vec<i64> = [3, 1, 2]
    d.sort_by_key_desc(|x| x * 2)
    let lo: i64 = m.clone().into_iter().max_by_key(|x| 0 - *x).unwrap_or(0)
    let hi: i64 = m.clone().into_iter().min_by_key(|x| 0 - *x).unwrap_or(0)
    let (p, q): (Vec<i64>, Vec<i64>) = m.into_iter().partition(|x| *x > 1)
    println("${d[0]} ${lo} ${hi} ${p.len()}${q.len()}")
}
"#;
    agrees_everywhere(src, "2 2 3 3 70 3 2 3 2 22 7 2 2 1 3 1 4\n3 1 3 21\n");
}

/// Build `body` for Go and return the error: Go has the helpers for a list, an iterator or a range only.
fn go_refuses(body: &str, what: &str) {
    let src = format!("use std::collections::{{HashSet, HashMap}}\n\nfn main() {{\n{body}\n}}\n");
    let tmp = TempDir::new().unwrap();
    let e = wj_build(tmp.path(), "go", &src).expect_err("the Go build must refuse the shape");
    assert!(e.contains("error[WJ0209]: unsupported on this backend"), "{e}");
    assert!(e.contains(what), "{e}");
    assert!(e.contains("collect the set or map into a list first"), "{e}");
}

const SET: &str = "    let mut s: HashSet<i64> = HashSet::new()\n    s.insert(3)\n";
const MAP: &str = "    let mut s: HashMap<i64, i64> = HashMap::new()\n    s.insert(3, 4)\n";

#[test]
fn go_refuses_sort_by_key_on_a_set() {
    go_refuses(&format!("{SET}    s.sort_by_key(|x| x)\n    println(\"${{s.len()}}\")"), "sequence method `sort_by_key`");
}

#[test]
fn go_refuses_min_by_key_on_a_set() {
    go_refuses(&format!("{SET}    let m = s.min_by_key(|x| x * 2)\n    println(\"${{m.unwrap_or(0)}}\")"), "sequence method `min_by_key`");
}

#[test]
fn go_refuses_max_by_key_on_a_set() {
    go_refuses(&format!("{SET}    let m = s.max_by_key(|x| x * 2)\n    println(\"${{m.unwrap_or(0)}}\")"), "sequence method `max_by_key`");
}

#[test]
fn go_refuses_sort_by_key_on_a_map() {
    go_refuses(&format!("{MAP}    s.sort_by_key(|x| x.0)\n    println(\"${{s.len()}}\")"), "sequence method `sort_by_key`");
}

#[test]
fn go_refuses_min_by_key_on_a_map() {
    go_refuses(&format!("{MAP}    let m = s.min_by_key(|x| x.0)\n    println(\"${{m.is_some()}}\")"), "sequence method `min_by_key`");
}

#[test]
fn go_refuses_max_by_key_on_a_map() {
    go_refuses(&format!("{MAP}    let m = s.max_by_key(|x| x.0)\n    println(\"${{m.is_some()}}\")"), "sequence method `max_by_key`");
}

#[test]
fn go_refuses_group_by_on_a_set() {
    go_refuses(&format!("{SET}    println(\"${{s.group_by(|x| x % 2).len()}}\")"), "sequence method `group_by`");
}

#[test]
fn go_refuses_sorted_on_a_map() {
    go_refuses(&format!("{MAP}    println(\"${{s.sorted().len()}}\")"), "sequence method `sorted`");
}

/// JavaScript copies a set or map into an array (`{self:arr}`), so the same calls run there.
#[test]
fn javascript_runs_the_rows_on_a_set_and_a_map() {
    if tool_missing("node") {
        return;
    }
    let src = "use std::collections::{HashSet, HashMap}\n\nfn main() {\n    let mut s: HashSet<i64> = HashSet::new()\n    s.insert(3)\n    s.insert(4)\n    let mut m: HashMap<i64, i64> = HashMap::new()\n    m.insert(1, 2)\n    println(\"${s.group_by(|x| x % 2).len()} ${s.sorted().len()} ${m.to_list().len()}\")\n}\n";
    assert_eq!(run("javascript", src).unwrap(), "2 2 1\n");
}
