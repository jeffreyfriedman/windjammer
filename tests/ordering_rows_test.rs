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

//! `Ordering` and the comparison family (`cmp`, `partial_cmp`, `sort_by`, `max_by`, `then_with`, ...) are rows of
//! `std/rust_core.wji`, chosen by the receiver's type: a program's own `fn cmp`, or its own type with a `then_with` or a
//! `partial_cmp`, is its own on every backend. A comparison the targets cannot make is refused with a clean error.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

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

#[test]
fn a_user_fn_named_cmp_is_the_programs_own() {
    let src = r#"
fn cmp(a: i64, b: i64) -> i64 {
    if a < b {
        return 10
    }
    20
}

fn main() {
    let x: i64 = 2
    let y: i64 = 1
    println("${cmp(x, y)} ${cmp(y, x)} ${x.cmp(y).is_gt()}")
}
"#;
    agrees_everywhere(src, "20 10 true\n");
}

#[test]
fn a_user_type_with_then_with_and_partial_cmp_keeps_its_own_methods() {
    let src = r#"
struct Score {
    v: i64,
}

impl Score {
    fn partial_cmp(self, other: Score) -> i64 {
        other.v - self.v
    }

    fn then_with(self, n: i64) -> i64 {
        self.v + n
    }
}

fn main() {
    let a = Score { v: 3 }
    let b = Score { v: 5 }
    println("${a.partial_cmp(b)} ${a.then_with(10)}")
}
"#;
    agrees_everywhere(src, "2 13\n");
}

#[test]
fn the_comparison_rows_run_alike_on_every_backend() {
    let src = r#"
use std::cmp::Ordering

fn main() {
    let mut v: Vec<i64> = [3, 1, 2]
    v.sort_by(|a, b| b.cmp(a))
    let hi = v.clone().into_iter().max_by(|a, b| a.cmp(b)).unwrap_or(0)
    let lo = v.clone().into_iter().min_by(|a, b| a.cmp(b)).unwrap_or(0)
    let o = Ordering::Equal.then_with(|| Ordering::Less).reverse()
    println("${v[0]} ${hi} ${lo} ${o.is_gt()}")
}
"#;
    agrees_everywhere(src, "3 3 1 true\n");
}

/// Build `body` for Go and return the error: the shape has no Go rule (it used to print a call Go rejects).
fn go_refuses(body: &str) -> String {
    let src = format!("use std::collections::{{HashSet, HashMap}}\n\nfn main() {{\n{body}\n}}\n");
    let tmp = TempDir::new().unwrap();
    let e = wj_build(tmp.path(), "go", &src).expect_err("the Go build must refuse the shape");
    assert!(e.contains("error[WJ0209]: unsupported on this backend"), "{e}");
    e
}

#[test]
fn go_refuses_max_by_on_a_set() {
    let e = go_refuses("    let mut s: HashSet<i64> = HashSet::new()\n    s.insert(3)\n    let m = s.max_by(|a, b| a.cmp(b))\n    println(\"${m.unwrap_or(0)}\")");
    assert!(e.contains("cannot infer receiver type for `.cmp()`"), "{e}");
}

#[test]
fn go_refuses_max_by_key_on_a_set() {
    let e = go_refuses("    let mut s: HashSet<i64> = HashSet::new()\n    s.insert(3)\n    let m = s.max_by_key(|a| a * 2)\n    println(\"${m.unwrap_or(0)}\")");
    assert!(e.contains("sequence method `max_by_key`"), "{e}"); // the enumerable row refuses it (std/enumerable.wji)
}

#[test]
fn go_refuses_min_by_on_a_map() {
    let e = go_refuses("    let mut s: HashMap<i64, i64> = HashMap::new()\n    s.insert(3, 4)\n    let m = s.min_by(|a, b| a.cmp(b))\n    println(\"${m.is_some()}\")");
    assert!(e.contains("cannot infer receiver type for `.cmp()`"), "{e}");
}

#[test]
fn go_refuses_min_by_key_on_a_map() {
    let e = go_refuses("    let mut s: HashMap<i64, i64> = HashMap::new()\n    s.insert(3, 4)\n    let m = s.min_by_key(|a| a.0)\n    println(\"${m.is_some()}\")");
    assert!(e.contains("sequence method `min_by_key`"), "{e}"); // the enumerable row refuses it (std/enumerable.wji)
}

#[test]
fn go_refuses_max_by_on_an_option() {
    let e = go_refuses("    let o: Option<i64> = Some(3)\n    let m = o.max_by(|a, b| a.cmp(b))\n    println(\"${m.unwrap_or(0)}\")");
    assert!(e.contains("cannot infer receiver type for `.cmp()`"), "{e}");
}

#[test]
fn go_refuses_max_by_key_on_an_option() {
    let e = go_refuses("    let o: Option<i64> = Some(3)\n    let m = o.max_by_key(|a| a * 2)\n    println(\"${m.unwrap_or(0)}\")");
    assert!(e.contains("`Option<i64>::max_by_key` is not supported"), "{e}");
}
