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

//! `@requires` / `@ensures` on every exit path, in compiled and interpreted mode.
//!
//! 1. An early `return` or `?` must reach the `@ensures` check.
//! 2. A range quantifier in `@requires` must check the real condition.
//! 3. A borrowed `Vec` parameter used in `@ensures` is snapshotted with a clone (compiles).
//!
//! Each case runs the same program compiled (`wj run --compiled`) and interpreted (`wj run --interpret`);
//! both modes must agree.

use std::process::Command;

struct Outcome {
    ok: bool,
    out: String,
}

fn run(source: &str, interpret: bool) -> Outcome {
    let dir = tempfile::TempDir::new().unwrap();
    let f = dir.path().join("main.wj");
    std::fs::write(&f, source).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wj"));
    cmd.arg("run");
    cmd.arg(if interpret { "--interpret" } else { "--compiled" });
    let o = cmd.arg(&f).current_dir(dir.path()).output().unwrap();
    Outcome {
        ok: o.status.success(),
        out: format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
    }
}

/// The program must pass in both modes with `expect` in its output.
fn passes_in_both(source: &str, expect: &str) {
    for interpret in [false, true] {
        let r = run(source, interpret);
        assert!(r.ok && r.out.contains(expect), "interpret={interpret}: expected success with `{expect}`:\n{}", r.out);
    }
}

/// The program must fail with `needle` in its output in both modes.
fn violates_in_both(source: &str, needle: &str) {
    for interpret in [false, true] {
        let r = run(source, interpret);
        assert!(!r.ok && r.out.contains(needle), "interpret={interpret}: expected `{needle}` and a failing exit:\n{}", r.out);
    }
}

const EARLY_RETURN: &str = r#"
@ensures(result >= 0)
fn early(x: int) -> int {
    if x < 0 {
        return x
    }
    x
}

fn main() {
    println("ok ${early(3)}")
    println("bad ${early(-3)}")
}
"#;

#[test]
fn early_return_reaches_ensures() {
    violates_in_both(EARLY_RETURN, "Postcondition violation");
}

#[test]
fn early_return_ensures_passes_when_satisfied() {
    let src = EARLY_RETURN.replace("    println(\"bad ${early(-3)}\")\n", "");
    passes_in_both(&src, "ok 3");
}

#[test]
fn question_mark_exit_reaches_ensures() {
    let src = r#"
fn fallible(n: int) -> Result<int, string> {
    if n < 0 {
        return Err("negative")
    }
    Ok(n * 2)
}

@ensures(result.is_ok())
fn parse(n: int) -> Result<int, string> {
    let doubled = fallible(n)?
    Ok(doubled)
}

fn main() {
    println("ok ${parse(4).is_ok()}")
    println("bad ${parse(-1).is_ok()}")
}
"#;
    violates_in_both(src, "Postcondition violation");
}

const QUANTIFIER: &str = r#"
@requires((1..v.len()).all(|k| v[k - 1] <= v[k]))
fn first(v: Vec<int>) -> int {
    v[0]
}

fn main() {
    println("sorted ${first(vec![1, 2, 3])}")
    println("unsorted ${first(vec![3, 1, 2])}")
}
"#;

#[test]
fn range_quantifier_requires_checks_the_real_condition() {
    violates_in_both(QUANTIFIER, "Precondition violation");
}

#[test]
fn range_quantifier_requires_passes_when_true() {
    let src = QUANTIFIER.replace("    println(\"unsorted ${first(vec![3, 1, 2])}\")\n", "");
    passes_in_both(&src, "sorted 1");
}

#[test]
fn range_quantifier_is_not_compiled_to_a_constant() {
    let dir = tempfile::TempDir::new().unwrap();
    let f = dir.path().join("main.wj");
    std::fs::write(&f, QUANTIFIER).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["build", "--no-cargo"])
        .arg(&f)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let rs = std::fs::read_to_string(dir.path().join("build/main.rs")).unwrap();
    assert!(!rs.contains("true.all(true)"), "quantifier collapsed to a constant:\n{rs}");
}

#[test]
fn vec_param_in_ensures_is_snapshotted_with_a_clone() {
    let src = r#"
@ensures(result == v.len() as int)
fn count(v: Vec<int>) -> int {
    v.len() as int
}

fn main() {
    println("count ${count(vec![1, 2, 3])}")
}
"#;
    passes_in_both(src, "count 3");
}

/// `self` in `@ensures` is the exit state in BOTH engines (design #43: a bare name means its exit value).
/// The struct is deliberately not `Clone`: codegen must not snapshot `self`.
fn self_program(condition: &str) -> String {
    format!(
        r#"
struct Counter {{
    count: int,
}}

impl Counter {{
    @ensures({condition})
    fn bump(self) {{
        self.count = self.count + 1
    }}
}}

fn main() {{
    let mut c = Counter {{ count: 0 }}
    c.bump()
    println("count ${{c.count}}")
}}
"#
    )
}

#[test]
fn self_in_ensures_is_the_exit_state_in_both_engines() {
    // Entry count is 0, exit count is 1: an entry snapshot would fail this, the exit state passes.
    passes_in_both(&self_program("self.count > 0"), "count 1");
}

#[test]
fn self_in_ensures_violation_is_reported_in_both_engines() {
    violates_in_both(&self_program("self.count > 5"), "Postcondition violation");
}

#[test]
fn self_in_ensures_is_not_snapshotted_in_generated_rust() {
    let dir = tempfile::TempDir::new().unwrap();
    let f = dir.path().join("main.wj");
    std::fs::write(&f, self_program("self.count > 0")).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["build", "--no-cargo"])
        .arg(&f)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let rs = std::fs::read_to_string(dir.path().join("build/main.rs")).unwrap();
    assert!(!rs.contains("__self__for_ensures"), "self was snapshotted:\n{rs}");
}
