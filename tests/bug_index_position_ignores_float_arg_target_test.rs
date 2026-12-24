#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
    feature = "codegen_tests",
))]

//! WJ0020 (rustc E0277 `f64 + i64`): `data.push(av[(i * cols + j) as usize])` with
//! `av: Vec<f64>` emitted `av[(((i * cols) as f64 + j) as f64) as usize]`. The push
//! argument expects an `f64` element, and that expectation leaked into the index
//! position, whose operands are `int`. An index is a position, never the element's value.
//! Dogfooding source: a downstream compute project adapters/cpu (`run_loop` scan slices).

#[path = "common/integration_test_helpers.rs"]
mod integration_test_helpers;

use integration_test_helpers::MultiFileTest;

const SRC: &str = r#"
pub fn flatten(av: Vec<f64>, rows: int, cols: int) -> Vec<f64> {
    let mut data: Vec<f64> = Vec::new()
    let mut i = 0
    while i < rows {
        let mut j = 0
        while j < cols {
            data.push(av[(i * cols + j) as usize])
            j = j + 1
        }
        i = i + 1
    }
    data
}

fn scale(x: f64) -> f64 {
    x * 2.0
}

pub fn scaled_at(av: Vec<f64>, i: int, j: int) -> f64 {
    scale(av[(i + j) as usize])
}

pub fn window(av: Vec<f64>, start: int, len: int) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new()
    out.push(av[(start + len) as usize])
    out
}
"#;

#[test]
fn index_position_ignores_float_element_target_of_push_and_call_args() {
    let mut test = MultiFileTest::new();
    test.add_file("lib.wj", SRC);
    let map = test.compile().expect("compile");
    let rs = map.get("lib.rs").expect("lib.rs");
    assert!(
        !rs.contains("as f64) as usize") && !rs.contains("as f64 + j"),
        "index operands must stay int, not be cast to the element's f64:\n{rs}"
    );
    assert!(
        rs.contains("av[wj_as::<usize, _>(i * cols + j)]"),
        "push argument index must keep int arithmetic:\n{rs}"
    );
    assert!(
        rs.contains("av[wj_as::<usize, _>(i + j)]"),
        "call argument index must keep int arithmetic:\n{rs}"
    );
    assert!(
        rs.contains("av[wj_as::<usize, _>(start + len)]"),
        "push argument index must keep int arithmetic:\n{rs}"
    );
    test.cargo_check().expect("cargo check");
}
