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

//! A method named `get` on a struct the program declares is an ordinary method, even when the struct's name is
//! also a std map type (`Map`): its key is passed as written and its `Option` result is not `.copied()`.
//! A real `HashMap::get` keeps its map handling.

#[path = "common/test_utils.rs"]
mod test_utils;

#[test]
fn user_struct_named_like_a_std_map_keeps_its_get_call_as_written() {
    let source = r#"
pub struct Map;
impl Map {
    pub fn get(self, key: i32) -> Option<i32> {
        None
    }
}
pub fn process(m: Map) -> i32 {
    if let Some(v) = m.get(0) {
        v
    } else {
        0
    }
}
"#;
    let rust = test_utils::compile_single_result(source).expect("compile");
    assert!(
        rust.contains("m.get(0_i32)"),
        "the key must be passed as written:\n{rust}"
    );
    assert!(
        !rust.contains(".copied()") && !rust.contains(".get(&"),
        "user `get` must not get map handling:\n{rust}"
    );
}

#[test]
fn hashmap_get_keeps_borrowed_key_and_copied_value() {
    let source = r#"
use std::collections::HashMap

pub fn lookup(scores: HashMap<i32, i32>, key: i32) -> i32 {
    if let Some(v) = scores.get(key) {
        v
    } else {
        0
    }
}
"#;
    let rust = test_utils::compile_single_result(source).expect("compile");
    assert!(
        rust.contains(".get(&key)") && rust.contains(".copied()"),
        "HashMap::get must borrow the key and copy the value:\n{rust}"
    );
}

#[test]
fn declared_types_of_one_unit_do_not_leak_into_the_next_compile() {
    let user_map = r#"
pub struct Map;
impl Map {
    pub fn get(self, key: i32) -> Option<i32> {
        None
    }
}
pub fn process(m: Map) -> i32 {
    if let Some(v) = m.get(0) {
        v
    } else {
        0
    }
}
"#;
    let std_map = r#"
use std::collections::HashMap

pub fn lookup(scores: HashMap<i32, i32>, key: i32) -> i32 {
    if let Some(v) = scores.get(key) {
        v
    } else {
        0
    }
}
"#;
    // Same thread, back to back, in both orders: the declared names of one unit must not reach the other.
    for _ in 0..2 {
        let first = test_utils::compile_single_result(user_map).expect("compile");
        assert!(first.contains("m.get(0_i32)"), "{first}");
        let second = test_utils::compile_single_result(std_map).expect("compile");
        assert!(
            second.contains(".get(&key)") && second.contains(".copied()"),
            "{second}"
        );
    }
}
