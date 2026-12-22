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
    // The std `Map<K, V>` (not `HashMap`): the very name the first unit declares, so a leaked declared-name set
    // would turn it into a user type and lose its map handling.
    let std_map = r#"
use std::map::Map

pub fn lookup(scores: Map<i32, i32>, key: i32) -> i32 {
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

const USER_MAP_UNIT: &str = r#"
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

const STD_MAP_UNIT: &str = r#"
use std::map::Map

pub fn lookup(scores: Map<i32, i32>, key: i32) -> i32 {
    if let Some(v) = scores.get(key) {
        v
    } else {
        0
    }
}
"#;

fn assert_user_map_unit(rust: &str) {
    assert!(
        rust.contains("m.get(0_i32)") && !rust.contains(".copied()"),
        "{rust}"
    );
}

fn assert_std_map_unit(rust: &str) {
    assert!(
        rust.contains(".get(&key)") && rust.contains(".copied()"),
        "{rust}"
    );
}

#[test]
fn declared_types_of_one_module_do_not_leak_into_the_other_modules_of_a_build() {
    // One build, the declaring module before and after the std-map module: neither order may let the declared
    // `Map` reach the module that uses the std one (or the std `Map` reach the declaring one).
    for (user_file, std_file) in [("a_user", "b_std"), ("b_user", "a_std")] {
        let mods = format!("mod {user_file}\nmod {std_file}\n");
        let files = test_utils::compile_project(&[
            ("mod.wj", mods.as_str()),
            (&format!("{user_file}.wj"), USER_MAP_UNIT),
            (&format!("{std_file}.wj"), STD_MAP_UNIT),
        ]);
        assert_user_map_unit(&files[&format!("{user_file}.rs")]);
        assert_std_map_unit(&files[&format!("{std_file}.rs")]);
    }
}

#[test]
fn declared_types_of_one_build_do_not_leak_into_the_next_build() {
    // Builds back to back in this process: state kept from one build must not reach the next.
    for _ in 0..2 {
        let user = test_utils::compile_project(&[
            ("mod.wj", "mod only_user\n"),
            ("only_user.wj", USER_MAP_UNIT),
        ]);
        assert_user_map_unit(&user["only_user.rs"]);
        let std = test_utils::compile_project(&[
            ("mod.wj", "mod only_std\n"),
            ("only_std.wj", STD_MAP_UNIT),
        ]);
        assert_std_map_unit(&std["only_std.rs"]);
    }
}
