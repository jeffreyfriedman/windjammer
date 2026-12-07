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

//! `t.find("x") ?? -1` and `t.find("x").unwrap_or(-1)` on an `Option<usize>` index with a signed default give the
//! WJ `int` (-1 when absent, the index when present), as the interpreter does. Both spellings share one lowering
//! (`??` desugars to `unwrap_or_else(|| d)`): the index is widened to `i64`, never `-1` against a `usize` (E0308).

#[path = "common/test_utils.rs"]
mod test_utils;

use std::path::Path;
use std::process::Command;

const CASES: &[(&str, &str)] = &[
    (
        "?? with a negative literal, return position",
        r#"fn f(t: string) -> int { t.find("x") ?? -1 }
fn main() { println("${f("abx")} ${f("ab")}") }
"#,
    ),
    (
        "unwrap_or with a negative literal, return position",
        r#"fn f(t: string) -> int { t.find("x").unwrap_or(-1) }
fn main() { println("${f("abx")} ${f("ab")}") }
"#,
    ),
    (
        "?? in a let without an expected type, arithmetic on the result",
        r#"fn main() {
    let s = "abxd"
    let a = s.find("x") ?? -1
    let b = s.find("q") ?? -1
    println("${a} ${b} ${a + b}")
}
"#,
    ),
    (
        "unwrap_or in a let without an expected type, arithmetic on the result",
        r#"fn main() {
    let s = "abxd"
    let a = s.find("x").unwrap_or(-1)
    let b = s.find("q").unwrap_or(-1)
    println("${a} ${b} ${a + b}")
}
"#,
    ),
    (
        "?? with an int variable default",
        r#"fn f(t: string, d: int) -> int { t.find("x") ?? d }
fn main() { println("${f("abx", -5)} ${f("ab", -5)}") }
"#,
    ),
    (
        "?? binding compared with < and >=",
        r#"fn lt(t: string) -> bool { let x = t.find("x") ?? -1; x < 0 }
fn ge(t: string) -> bool { let x = t.find("x") ?? -1; x >= 0 }
fn main() { println("${lt("ab")} ${ge("ab")} ${lt("abx")} ${ge("abx")}") }
"#,
    ),
    (
        "unwrap_or binding compared with < and >=",
        r#"fn lt(t: string) -> bool { let x = t.find("x").unwrap_or(-1); x < 0 }
fn ge(t: string) -> bool { let x = t.find("x").unwrap_or(-1); x >= 0 }
fn main() { println("${lt("ab")} ${ge("ab")} ${lt("abx")} ${ge("abx")}") }
"#,
    ),
    (
        "two ?? bindings in an && comparison",
        r#"fn f(t: string, u: string) -> bool {
    let x = t.find("x") ?? -1
    let y = u.find("y") ?? -1
    x >= 0 && y < x
}
fn main() { println("${f("abx", "y")} ${f("abx", "aaay")} ${f("ab", "y")}") }
"#,
    ),
    (
        "?? binding passed to an int param and returned as int",
        r#"fn twice(n: int) -> int { n * 2 }
fn g(t: string) -> int { let x = t.find("x") ?? -1; twice(x) }
fn h(t: string) -> int { let x = t.find("x") ?? -1; x }
fn main() { println("${g("abx")} ${g("ab")} ${h("abx")} ${h("ab")}") }
"#,
    ),
    (
        "?? with a zero literal default into a usize let",
        r#"fn main() {
    let s = "abxd"
    let i: usize = s.find("x") ?? 0
    let j: usize = s.find("q") ?? 0
    println("${i} ${j}")
}
"#,
    ),
    (
        "?? with a literal default returned as usize",
        r#"fn f(s: string) -> usize { s.find("x") ?? 0 }
fn main() { println("${f("abx")} ${f("ab")}") }
"#,
    ),
    (
        "?? with a positive literal default",
        r#"fn f(t: string) -> int { t.find("x") ?? 7 }
fn main() { println("${f("abx")} ${f("ab")}") }
"#,
    ),
    (
        "unwrap_or with a positive literal default",
        r#"fn f(t: string) -> int { t.find("x").unwrap_or(7) }
fn main() { println("${f("abx")} ${f("ab")}") }
"#,
    ),
];

fn run(cmd: &mut Command) -> (bool, String) {
    let out = cmd.output().expect("spawn");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr))
}

fn interpreted(dir: &Path) -> String {
    let (ok, out) = run(Command::new(test_utils::wj_binary()).args(["run", "--interpret", "main.wj"]).current_dir(dir));
    assert!(ok, "interpreter failed:\n{out}");
    out.lines().filter(|l| !l.is_empty() && !l.contains("warn") && !l.contains("-->") && !l.starts_with(' ') && !l.starts_with("note")).collect::<Vec<_>>().join("\n")
}

fn compiled(dir: &Path) -> Result<String, String> {
    let out_dir = dir.join("out");
    let _ = std::fs::remove_dir_all(&out_dir);
    let (ok, out) = run(Command::new(test_utils::wj_binary()).args(["build", "main.wj", "-o", "out", "--no-cargo"]).current_dir(dir));
    if !ok {
        return Err(format!("wj build failed:\n{out}"));
    }
    let rs = std::fs::read_to_string(out_dir.join("main.rs")).expect("generated main.rs");
    let (ok, diag) = run(Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(dir.join("prog")).arg(out_dir.join("main.rs")));
    if !ok {
        return Err(format!("rustc rejected the generated Rust:\n{diag}\n{rs}"));
    }
    let (ok, stdout) = run(&mut Command::new(dir.join("prog")));
    if !ok {
        return Err(format!("compiled program failed:\n{stdout}\n{rs}"));
    }
    Ok(stdout.trim().to_string())
}

#[test]
fn find_with_signed_default_compiles_and_matches_the_interpreter() {
    let mut failures = Vec::new();
    for (name, src) in CASES {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.wj"), src).unwrap();
        let want = interpreted(dir.path());
        match compiled(dir.path()) {
            Ok(got) if got == want => {}
            Ok(got) => failures.push(format!("[{name}] compiled {got:?} != interpreted {want:?}")),
            Err(e) => failures.push(format!("[{name}] {e}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn find_with_signed_default_has_the_expected_values() {
    let cases: &[(&str, &str)] = &[
        ("fn f(t: string) -> int { t.find(\"x\") ?? -1 }\nfn main() { println(\"${f(\"abx\")} ${f(\"ab\")}\") }\n", "2 -1"),
        ("fn f(t: string) -> int { t.find(\"x\").unwrap_or(-1) }\nfn main() { println(\"${f(\"abx\")} ${f(\"ab\")}\") }\n", "2 -1"),
        ("fn main() {\n    let s = \"abxd\"\n    let a = s.find(\"x\") ?? -1\n    let b = s.find(\"q\") ?? -1\n    println(\"${a} ${b} ${a + b}\")\n}\n", "2 -1 1"),
        ("fn f(t: string) -> int { t.find(\"x\") ?? 7 }\nfn main() { println(\"${f(\"abx\")} ${f(\"ab\")}\") }\n", "2 7"),
        ("fn lt(t: string) -> bool { let x = t.find(\"x\") ?? -1; x < 0 }\nfn ge(t: string) -> bool { let x = t.find(\"x\") ?? -1; x >= 0 }\nfn main() { println(\"${lt(\"ab\")} ${ge(\"ab\")} ${lt(\"abx\")} ${ge(\"abx\")}\") }\n", "true false false true"),
        ("fn f(t: string, u: string) -> bool {\n    let x = t.find(\"x\") ?? -1\n    let y = u.find(\"y\") ?? -1\n    x >= 0 && y < x\n}\nfn main() { println(\"${f(\"abx\", \"y\")} ${f(\"abx\", \"aaay\")} ${f(\"ab\", \"y\")}\") }\n", "true false false"),
        ("fn twice(n: int) -> int { n * 2 }\nfn g(t: string) -> int { let x = t.find(\"x\") ?? -1; twice(x) }\nfn h(t: string) -> int { let x = t.find(\"x\") ?? -1; x }\nfn main() { println(\"${g(\"abx\")} ${g(\"ab\")} ${h(\"abx\")} ${h(\"ab\")}\") }\n", "4 -2 2 -1"),
    ];
    for (src, want) in cases {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.wj"), src).unwrap();
        assert_eq!(compiled(dir.path()).as_deref(), Ok(*want), "{src}");
    }
}
