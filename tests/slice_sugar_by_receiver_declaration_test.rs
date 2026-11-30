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
//! `x[a..b]` is lowered by the parser to a two-argument call of its slice-sugar method. Whether a call of that name
//! is the range index is decided by the receiver's declaration: a user type that declares its own `slice(a, b)`
//! method is calling that method. Deciding by the method's name alone turned `cake.slice(1, 4)` into `&cake[1..4]`.
#[path = "common/test_utils.rs"]
mod test_utils;

const SOURCE: &str = r#"
struct Cake {
    layers: int,
}

impl Cake {
    fn slice(self, from: int, to: int) -> int {
        self.layers * (to - from)
    }
}

fn main() {
    let c = Cake { layers: 3 }
    let n = c.slice(1, 4)
    println("{}", n)
    let v = vec![1, 2, 3, 4]
    let w = v[1..3]
    println("{}", w.len())
    let s = "abcdef"
    let t = s[1..3]
    println("{}", t)
}
"#;

#[test]
fn a_user_method_named_like_the_slice_sugar_is_called_not_indexed() {
    let rust = test_utils::compile_single(SOURCE);
    assert!(rust.contains("c.slice(1"), "the user's method is called:\n{rust}");
    assert!(!rust.contains("c[1..4]"), "a user type is not range-indexed:\n{rust}");
}

#[test]
fn a_range_index_on_a_list_or_text_is_still_a_rust_slice() {
    let rust = test_utils::compile_single(SOURCE);
    assert!(rust.contains("v[1..3]"), "the list range index is a slice:\n{rust}");
    assert!(rust.contains("s[1..3]"), "the text range index is a slice:\n{rust}");
    test_utils::verify_rust_compiles(&rust).unwrap_or_else(|e| panic!("generated Rust compiles:\n{e}\n{rust}"));
}
