//! A function kept as a value does what it does where it is named (SPEC-EFF-004): `let f = std::fs::write` performs
//! `fs.write`, whichever way the program writes the function down and whatever it keeps it in.

use std::path::Path;
use windjammer::check::check_sources;

fn codes(src: &str) -> Vec<String> {
    let found = check_sources(Path::new("."), &[("main.wj".to_string(), src.to_string())]);
    found.into_iter().filter(|d| d.is_error()).map(|d| d.code).collect()
}

/// `{}` is the body of a `@pure` function.
fn pure(items: &str, body: &str) -> Vec<String> {
    codes(&format!("{items}\n@pure\nfn save() {{\n{body}\n}}\n\nfn main() {{ save() }}\n"))
}

const STORE: &str = r#"use std::fs

struct Store { n: int }

impl Store {
    fn wipe() -> int {
        let _ = fs::write("a", "x")
        1
    }
    fn put(self) -> int {
        let _ = fs::write("a", "x")
        self.n
    }
}
"#;

// Must-fail: keep only the program's own functions in `Walker::name_value`, and every std line is accepted.
#[test]
fn naming_a_function_that_writes_is_not_pure() {
    let own = "use std::fs\nfn put(p: string, s: string) { let _ = fs::write(p, s) }\n";
    for (items, body) in [
        ("", "    let f = std::fs::write\n    let _ = f(\"a\", \"x\")"),
        ("use std::fs", "    let f = fs::write\n    let _ = f(\"a\", \"x\")"),
        ("use std::fs", "    let f = fs.write\n    let _ = f(\"a\", \"x\")"),
        ("use std::fs::write", "    let f = write\n    let _ = f(\"a\", \"x\")"),
        ("use std::fs::write as w", "    let f = w\n    let _ = f(\"a\", \"x\")"),
        ("", "    use std::fs::write\n    let f = write\n    let _ = f(\"a\", \"x\")"),
        ("", "    let fs = [std::fs::write]\n    for f in fs { let _ = f(\"a\", \"x\") }"),
        ("struct J { run: fn(string, string) -> Result<(), string> }", "    let j = J { run: std::fs::write }\n    let _ = (j.run)(\"a\", \"x\")"),
        ("fn go(f: fn(string, string) -> Result<(), string>) { let _ = f(\"a\", \"x\") }", "    go(std::fs::write)"),
        ("const F: fn(string, string) -> Result<(), string> = std::fs::write", "    let _ = F(\"a\", \"x\")"),
        ("const F: fn(string, string) -> Result<(), string> = std::fs::write\nconst G: fn(string, string) -> Result<(), string> = F", "    let g = G\n    let _ = g(\"a\", \"x\")"),
        ("extern fn beep()", "    let f = beep\n    f()"),
        (own, "    let f = put\n    f(\"a\", \"x\")"),
        (STORE, "    let f = Store::wipe\n    let _ = f()"),
        (STORE, "    let f = Store::put\n    let _ = f(Store { n: 1 })"),
    ] {
        assert_eq!(pure(items, body), ["WJ0042"], "{items}\n{body}");
    }
}

#[test]
fn a_value_that_does_nothing_stays_pure() {
    for (items, body) in [
        ("", "    let f = std::math::sqrt\n    let _ = f(4.0)"),
        ("use std::fs", "    let write = |a: int| a + 1\n    let f = write\n    let _ = f(1)"),
        ("fn write(n: int) -> int { n }", "    let f = write\n    let _ = f(1)"),
        ("const LIMIT: int = 5", "    let n = LIMIT\n    let _ = n + 1"),
        ("fn twice(f: fn(int) -> int, n: int) -> int { f(f(n)) }\nfn one(n: int) -> int { n + 1 }", "    let _ = twice(one, 1)"),
    ] {
        assert_eq!(pure(items, body), Vec::<String>::new(), "{items}\n{body}");
    }
}

fn effects(src: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.wj");
    std::fs::write(&file, src).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj")).arg("explain-effects").arg(&file).output().unwrap();
    String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect()
}

/// SPEC-EFF-005: what was read out of a field or a list is unknown also when a local holds it first.
#[test]
fn a_stored_function_is_open_through_a_local() {
    let lines = effects(
        "struct Job { run: fn() -> int }\n\
         fn field(j: Job) -> int {\n    let f = j.run\n    f()\n}\n\
         fn list(fs: Vec<fn() -> int>) -> int {\n    let mut n = 0\n    for f in fs { n += f() }\n    n\n}\n\
         fn known() -> int {\n    let f = || 1\n    f()\n}\n\
         fn main() { println(\"${field(Job { run: || 1 })} ${list([|| 2])} ${known()}\") }\n",
    );
    for want in ["field: pure + ?", "list: pure + ?", "known: pure"] {
        assert!(lines.iter().any(|l| l == want), "{want}: {lines:?}");
    }
}

/// A local built from itself again and again holds each function once. Holding it once per mention doubled the list with
/// every statement, and a script of ordinary length used all the memory there is.
#[test]
fn a_local_built_from_itself_holds_each_function_once() {
    let steps = "    all = join(all.clone(), all)\n".repeat(200);
    let program = format!(
        "use std::fs\n\nfn join(a: Vec<fn(string, string) -> Result<(), string>>, b: Vec<fn(string, string) -> Result<(), string>>) -> Vec<fn(string, string) -> Result<(), string>> {{ if a.len() > 0 {{ a }} else {{ b }} }}\n\n@pure\nfn save() {{\n    let mut all = [fs::write]\n{steps}    for f in all {{ let _ = f(\"a\", \"x\") }}\n}}\n\nfn main() {{ save() }}\n"
    );
    assert_eq!(codes(&program), ["WJ0042"]);
}
