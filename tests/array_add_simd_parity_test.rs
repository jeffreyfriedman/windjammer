//! The compiled backend runs `out[i] = a[i] + b[i]` loops over `f32` in vector lanes. The rewrite must not be
//! observable: a loop that indexes past the end panics exactly as the plain loop does (same element, same message),
//! and loops over other element types are left alone. Each program is run interpreted and compiled
//! (`wj build --no-cargo` + rustc). The successful f32 cases are in `tests/f32_parity/f32_array_add.wj`.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Output, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const SIMD: &str = "windjammer simd: f32 element-wise add";

struct Runs {
    interpreted: Output,
    compiled: Output,
    rust: String,
}

fn run_both(source: &str) -> Runs {
    let scratch = Scratch::new("arradd");
    let program = scratch.join("main.wj");
    std::fs::write(&program, source).unwrap();
    let interpreted = Command::new(WJ)
        .args(["run", "--interpret", "--no-lint"])
        .arg(&program)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let out = scratch.join("out");
    let build = Command::new(WJ)
        .args(["build", "--no-cargo", "--no-lint", "-o"])
        .arg(&out)
        .arg(&program)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "wj build: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let rs = out.join("main.rs");
    let bin = scratch.join("prog");
    let rustc = Command::new("rustc")
        .args(["--edition", "2021", "-A", "warnings", "-o"])
        .arg(&bin)
        .arg(&rs)
        .output()
        .unwrap();
    assert!(
        rustc.status.success(),
        "rustc: {}",
        String::from_utf8_lossy(&rustc.stderr)
    );
    Runs {
        interpreted,
        compiled: Command::new(&bin).output().unwrap(),
        rust: std::fs::read_to_string(&rs).unwrap(),
    }
}

/// `add` over `element` vectors: `out` has `out_len` elements, the loop runs to `bound`.
fn program(element: &str, bound_type: &str, out_len: usize, a: &str, b: &str) -> String {
    let zero = if element.starts_with('f') { "0.0" } else { "0" };
    format!(
        r#"
fn add(a: Vec<{element}>, b: Vec<{element}>, n: {bound_type}) -> Vec<{element}> {{
    let mut out: Vec<{element}> = Vec::new()
    for k in 0..{out_len} {{
        out.push({zero})
    }}
    for i in 0..n {{
        out[i] = a[i] + b[i]
    }}
    out
}}

fn main() {{
    println("start")
    let a: Vec<{element}> = [{a}]
    let b: Vec<{element}> = [{b}]
    for x in add(a, b, 8) {{
        println("${{x}}")
    }}
}}
"#
    )
}

const EIGHT: &str = "1.5, 2.5, 3.5, 4.5, 5.5, 6.5, 7.5, 8.5";
const FIVE: &str = "1.0, 2.0, 3.0, 4.0, 5.0";

fn assert_same_success(runs: &Runs) {
    assert!(
        runs.interpreted.status.success(),
        "{}",
        String::from_utf8_lossy(&runs.interpreted.stderr)
    );
    assert!(
        runs.compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&runs.compiled.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&runs.interpreted.stdout),
        String::from_utf8_lossy(&runs.compiled.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&runs.compiled.stdout)
            .lines()
            .count(),
        9
    );
}

fn assert_same_panic(runs: &Runs, message: &str) {
    for (engine, o) in [
        ("interpreted", &runs.interpreted),
        ("compiled", &runs.compiled),
    ] {
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(
            !o.status.success(),
            "{engine} did not panic: {}",
            String::from_utf8_lossy(&o.stdout)
        );
        assert!(
            err.contains(message),
            "{engine}: expected `{message}`, got:\n{err}"
        );
        assert_eq!(
            String::from_utf8_lossy(&o.stdout).trim_end(),
            "start",
            "{engine}"
        );
    }
}

#[test]
fn shorter_second_operand_panics_like_the_plain_loop() {
    let runs = run_both(&program("f32", "usize", 8, EIGHT, FIVE));
    assert!(
        runs.rust.contains(SIMD),
        "the f32 loop lost its vector lanes:\n{}",
        runs.rust
    );
    assert_same_panic(
        &runs,
        "index out of bounds: the len is 5 but the index is 5",
    );
}

#[test]
fn shorter_first_operand_panics_like_the_plain_loop() {
    let runs = run_both(&program("f32", "usize", 8, FIVE, EIGHT));
    assert!(runs.rust.contains(SIMD));
    assert_same_panic(
        &runs,
        "index out of bounds: the len is 5 but the index is 5",
    );
}

#[test]
fn shorter_destination_panics_like_the_plain_loop() {
    let runs = run_both(&program("f32", "usize", 6, EIGHT, EIGHT));
    assert!(runs.rust.contains(SIMD));
    assert_same_panic(
        &runs,
        "index out of bounds: the len is 6 but the index is 6",
    );
}

#[test]
fn f64_loop_compiles_without_f32_lanes() {
    let runs = run_both(&program(
        "f64",
        "usize",
        8,
        EIGHT,
        "16777216.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7",
    ));
    assert!(
        !runs.rust.contains("std::arch"),
        "f32 intrinsics on f64:\n{}",
        runs.rust
    );
    assert_same_success(&runs);
}

#[test]
fn i32_loop_compiles_without_f32_lanes() {
    let runs = run_both(&program(
        "i32",
        "usize",
        8,
        "1, 2, 3, 4, 5, 6, 7, 8",
        "16777217, 1, 2, 3, 4, 5, 6, 7",
    ));
    assert!(
        !runs.rust.contains("std::arch"),
        "f32 intrinsics on i32:\n{}",
        runs.rust
    );
    assert_same_success(&runs);
}

/// An `int` bound is not a `usize`, so it cannot be compared with the lengths: the plain loop is emitted.
#[test]
fn int_bound_compiles_as_the_plain_loop() {
    let runs = run_both(&program("f32", "int", 8, EIGHT, EIGHT));
    assert!(!runs.rust.contains("std::arch"), "{}", runs.rust);
    assert_same_success(&runs);
}
