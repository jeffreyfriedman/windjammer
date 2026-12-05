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

//! ADR-0018 `x ?? d` on an `Option` that may not be moved (a field behind a borrowed parameter or binding, an
//! `Option` binding a loop borrows) reads the receiver by value exactly as `x.unwrap_or(d)` does. `??` desugars to
//! `unwrap_or_else(|| d)`; lowering that through `.as_ref()` gave `&T` against an owned default (rustc E0308)
//! or moved out of the borrow (E0507), so `wj fix` (which rewrites `unwrap_or` to `??`) broke programs that
//! compiled.
//!
//! Every position is compiled with rustc and run; its output must equal the interpreter's. Both spellings
//! are checked, and `wj fix` of the `unwrap_or` spelling must still compile to the same output.

#[path = "common/test_utils.rs"]
mod test_utils;

use std::path::Path;
use std::process::Command;

/// (position, program in the `unwrap_or` spelling) — each program prints its result. The `??` spelling is derived
/// by [`as_coalesce`]; every default but a bare literal is lazy there (`unwrap_or_else(|| d)`), the lowering that regressed.
const CASES: &[(&str, &str)] = &[
    (
        "assignment to an owned field from a borrowed parameter's field",
        r#"struct In { flags: Option<Vec<string>> }
struct S { flags: Vec<string> }
fn take(input: In) -> S {
    let mut s = S { flags: [] }
    s.flags = input.flags.unwrap_or([])
    s
}
fn main() {
    let i = In { flags: Some(["a"]) }
    println("${take(i).flags.len()}")
}
"#,
    ),
    (
        "return of a borrowed parameter's field",
        r#"struct Node { placeholders: Option<Vec<string>> }
fn names(n: Node) -> Vec<string> {
    if n.placeholders.is_none() {
        return ["none"]
    }
    return n.placeholders.unwrap_or([])
}
fn main() {
    let n = Node { placeholders: Some(["p", "q"]) }
    println("${names(n).len()} ${names(Node { placeholders: None }).len()}")
}
"#,
    ),
    (
        "let of a borrowed parameter's field",
        r#"struct In { flags: Option<Vec<string>> }
fn count(input: In) -> int {
    let f = input.flags.unwrap_or(["x", "y"])
    f.len()
}
fn main() {
    println("${count(In { flags: None })} ${count(In { flags: Some(["a"]) })}")
}
"#,
    ),
    (
        "call argument from a borrowed parameter's field",
        r#"struct In { flags: Option<Vec<string>> }
fn size(v: Vec<string>) -> int { v.len() }
fn arg(input: In) -> int {
    size(input.flags.unwrap_or(["d"]))
}
fn main() {
    println("${arg(In { flags: Some(["a", "b"]) })} ${arg(In { flags: None })}")
}
"#,
    ),
    (
        "field of a borrowed loop binding",
        r#"struct Node { placeholders: Option<Vec<string>> }
fn total(nodes: Vec<Node>) -> int {
    let mut t = 0
    for n in nodes {
        let p = n.placeholders.unwrap_or(["z"])
        t = t + p.len()
    }
    t
}
fn main() {
    println("${total([Node { placeholders: None }, Node { placeholders: Some(["a", "b"]) }])}")
}
"#,
    ),
    (
        "Copy payload behind a borrowed parameter",
        r#"struct In { n: Option<int> }
fn pick(input: In) -> int {
    input.n.unwrap_or(-1)
}
fn main() {
    println("${pick(In { n: None })} ${pick(In { n: Some(4) })}")
}
"#,
    ),
    (
        "Option binding borrowed by a for loop",
        r#"fn total(opts: Vec<Option<Vec<string>>>) -> int {
    let mut t = 0
    for o in opts {
        let d = o.unwrap_or(["d", "e"])
        t = t + d.len()
    }
    t + opts.len()
}
fn main() {
    println("${total([None, Some(["a"])])}")
}
"#,
    ),
    (
        "Option binding with a Copy payload borrowed by a for loop",
        r#"fn sum(opts: Vec<Option<int>>) -> int {
    let mut t = 0
    for o in opts {
        let v = o.unwrap_or(-1)
        t = t + v
    }
    t + opts.len()
}
fn main() {
    println("${sum([None, Some(7)])}")
}
"#,
    ),
    (
        "owned binding moved as is",
        r#"struct In { flags: Option<Vec<string>> }
fn size(v: Vec<string>) -> int { v.len() }
fn own(o: Option<Vec<string>>) -> Vec<string> {
    o.unwrap_or(["d"])
}
fn main() {
    let m = In { flags: Some(["q", "r"]) }
    println("${size(m.flags.unwrap_or(["x"]))} ${own(None).len()}")
}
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

/// `wj build`, then rustc the generated Rust and run it: `Err` carries rustc's diagnostics.
fn compiled(dir: &Path) -> Result<(String, String), String> {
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
    assert!(ok, "{stdout}");
    Ok((stdout.trim().to_string(), rs))
}

/// The `x ?? d` spelling of a fixture's `x.unwrap_or(d)` calls (a dotted-path receiver; the default runs to the
/// matching close paren).
fn as_coalesce(src: &str) -> String {
    let mut out = String::new();
    let mut rest = src;
    while let Some(at) = rest.find(".unwrap_or(") {
        let head = &rest[..at];
        let recv_start = head.rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).map_or(0, |i| i + 1);
        let args = &rest[at + ".unwrap_or(".len()..];
        let mut depth = 0usize;
        let close = args
            .char_indices()
            .find(|&(_, c)| match c {
                '(' | '[' | '{' => { depth += 1; false }
                ')' | ']' | '}' if depth == 0 => true,
                ')' | ']' | '}' => { depth -= 1; false }
                _ => false,
            })
            .map(|(i, _)| i)
            .expect("balanced unwrap_or call");
        out.push_str(&head[..recv_start]);
        out.push_str(&format!("{} ?? {}", &head[recv_start..], &args[..close]));
        rest = &args[close + 1..];
    }
    out.push_str(rest);
    out
}

fn check(name: &str, src: &str, failures: &mut Vec<String>) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.wj"), src).unwrap();
    let want = interpreted(dir.path());
    match compiled(dir.path()) {
        Ok((got, rs)) if got == want => Some(rs),
        Ok((got, rs)) => {
            failures.push(format!("[{name}] compiled output {got:?} != interpreted {want:?}\n{rs}"));
            None
        }
        Err(e) => {
            failures.push(format!("[{name}] {e}"));
            None
        }
    }
}

/// The receiver of the payload default in the emitted Rust (`o.clone()` in `o.clone().unwrap_or_else(..)`), per call.
fn default_receivers(rs: &str) -> Vec<String> {
    let mut found = Vec::new();
    for marker in [".unwrap_or_else(", ".unwrap_or("] {
        for (at, _) in rs.match_indices(marker) {
            let head = &rs[..at];
            let start = head.rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '(' || c == ')')).map_or(0, |i| i + 1);
            let recv = head[start..].trim_start_matches(|c: char| c == '(');
            found.push(recv.to_string());
        }
    }
    found.sort();
    found
}

#[test]
fn coalesce_on_borrowed_option_compiles_and_matches_interpreter_in_every_position() {
    let mut failures = Vec::new();
    for (name, src) in CASES {
        let qq = as_coalesce(src);
        assert!(qq.contains(" ?? ") && !qq.contains("unwrap_or"), "[{name}] fixture rewrite:\n{qq}");
        let Some(rs) = check(name, &qq, &mut failures) else { continue };
        assert!(!rs.contains(".as_ref().unwrap_or"), "[{name}] `.as_ref()` makes the payload a reference:\n{rs}");
        // `??` reads its receiver exactly as `unwrap_or` does in the same position.
        if let Some(uo) = check(name, src, &mut failures) {
            assert_eq!(default_receivers(&rs), default_receivers(&uo), "[{name}] `??` and `unwrap_or` receivers differ:\n{rs}\n---\n{uo}");
        }
        if name.starts_with("owned binding") {
            // an owned receiver that is not read again moves: no needless copy
            assert!(rs.contains(" o.unwrap_or"), "[{name}] owned parameter must move:\n{rs}");
            assert!(rs.contains("m.flags.unwrap_or"), "[{name}] owned binding's field must move:\n{rs}");
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// `wj fix` rewrites `x.unwrap_or(d)` to `x ?? d`: the fixed program must still compile, to the same output.
#[test]
fn wj_fix_coalesce_rewrite_preserves_compiled_behaviour() {
    let mut failures = Vec::new();
    for (name, src) in CASES {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.wj");
        std::fs::write(&file, src).unwrap();
        let want = interpreted(dir.path());
        if let Err(e) = compiled(dir.path()) {
            failures.push(format!("[{name}] before wj fix: {e}"));
            continue;
        }
        let (ok, out) = run(Command::new(test_utils::wj_binary()).args(["fix", "main.wj"]).current_dir(dir.path()));
        assert!(ok, "[{name}] wj fix failed:\n{out}");
        let fixed = std::fs::read_to_string(&file).unwrap();
        assert!(fixed.contains(" ?? "), "[{name}] wj fix must rewrite `unwrap_or` to `??`:\n{fixed}");
        match compiled(dir.path()) {
            Ok((got, _)) if got == want => {}
            Ok((got, rs)) => failures.push(format!("[{name}] after wj fix: {got:?} != {want:?}\n{fixed}\n{rs}")),
            Err(e) => failures.push(format!("[{name}] after wj fix:\n{fixed}\n{e}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
