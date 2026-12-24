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

//! an index of signed type is cast to `usize` once, as a whole (`v[(k - 1 + off) as usize]`). The cast was
//! applied to the first operand only (`v[((k as usize) - 1 + off) as usize]`), which rustc rejects
//! ("cannot add `i64` to `usize`").

#[path = "common/test_utils.rs"]
mod test_utils;

const SOURCE: &str = r#"
fn offset_chain(v: Vec<int>, k: int, off: int) -> int { let a = v[k - 1 + off]; a }
fn offset_first(v: Vec<int>, k: int, off: int) -> int { let a = v[off + k]; a }
fn scaled(v: Vec<int>, k: int, off: int) -> int { let a = v[(k + off) * 2]; a }
fn minus_one(v: Vec<int>, k: int) -> int { let a = v[k - 1]; a }
fn nested(v: Vec<int>, w: Vec<int>, i: int) -> int { let a = v[w[i] + 1]; a }
fn trailing_minus(v: Vec<int>, k: int, off: int) -> int { let a = v[k + off - 1]; a }
fn unsigned(v: Vec<int>, i: usize, j: usize) -> int { let a = v[i + j - 1]; a }
fn plain(v: Vec<int>, k: int) -> int { let a = v[k]; a }
fn literal(v: Vec<int>) -> int { let a = v[0]; a }
fn store(mut v: Vec<int>, k: int, x: int) { v[k + 1] = x }
fn add_store(mut v: Vec<int>, k: int, x: int) { v[k + 1] += x }
fn add_store_chain(mut v: Vec<int>, k: int, off: int, x: int) { v[k - 1 + off] += x }
fn narrow(v: Vec<i32>, k: i32, off: i32) -> i32 { let a = v[k - 1 + off]; a }
"#;

fn emitted() -> String {
    test_utils::compile_single(SOURCE)
}

#[test]
fn signed_index_arithmetic_is_cast_once_as_a_whole() {
    let rs = emitted();
    for line in [
        "let a = v[(k - 1 + off) as usize];",
        "let a = v[(off + k) as usize];",
        "let a = v[((k + off) * 2) as usize];",
        "let a = v[(k - 1) as usize];",
        "let a = v[(w[i as usize] + 1) as usize];",
        "let a = v[(k + off - 1) as usize];",
        "v[(k + 1) as usize] = x;",
        "v[(k + 1) as usize] += x;",
        "v[(k - 1 + off) as usize] += x;",
    ] {
        assert!(rs.contains(line), "expected `{line}` in:\n{rs}");
    }
    assert!(
        !rs.contains("(k as usize)"),
        "the first operand must not be cast on its own:\n{rs}"
    );
    assert!(
        !rs.contains("(w[i as usize] as usize)"),
        "no operand is cast on its own:\n{rs}"
    );
}

#[test]
fn unsigned_plain_and_literal_indices_are_not_cast_again() {
    let rs = emitted();
    for line in ["let a = v[i + j - 1];", "let a = v[k as usize];", "let a = v[0];"] {
        assert!(rs.contains(line), "expected `{line}` in:\n{rs}");
    }
}

#[test]
fn index_arithmetic_emission_type_checks() {
    let rs = emitted();
    if let Err(e) = test_utils::verify_rust_compiles(&rs) {
        panic!("emitted Rust must type-check:\n{e}\n{rs}");
    }
}
