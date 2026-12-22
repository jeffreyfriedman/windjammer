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

//! Whether a receiver named like a std map (`Map`) is the std map is decided by the declaration its name has in
//! scope: a type the file declares, or one it `use`s from a crate module, is the user's type (its `get` is an
//! ordinary method); `std::map::Map`, however it is written, is the std map, even in a file that declares its own
//! `Map`. A `Map` declared in a module the file does not import is not in scope there.

#[path = "common/test_utils.rs"]
mod test_utils;

const USER_MAP_MODULE: &str = r#"
pub struct Map {
    pub n: i32,
}
impl Map {
    pub fn get(self, key: i32) -> Option<i32> {
        None
    }
}
"#;

fn project(a: &str, b: &str) -> std::collections::HashMap<String, String> {
    test_utils::compile_project(&[("mod.wj", "mod a\nmod b\n"), ("a.wj", a), ("b.wj", b)])
}

#[test]
fn map_imported_from_a_crate_module_is_the_users_type() {
    let files = project(
        USER_MAP_MODULE,
        r#"
use crate::a::Map

pub fn process(m: Map) -> i32 {
    if let Some(v) = m.get(0) {
        v
    } else {
        0
    }
}
"#,
    );
    let b = &files["b.rs"];
    assert!(
        b.contains("m.get(0_i32)"),
        "the key must be passed as written:\n{b}"
    );
    assert!(
        !b.contains(".copied()") && !b.contains(".get(&"),
        "an imported user `Map` must not get map handling:\n{b}"
    );
}

#[test]
fn map_imported_through_a_braced_use_is_the_users_type() {
    let files = project(
        USER_MAP_MODULE,
        r#"
use crate::a::{Map}

pub struct Holder {
    pub m: Map,
}
impl Holder {
    pub fn first(self, k: i32) -> i32 {
        if let Some(v) = self.m.get(k) {
            v
        } else {
            0
        }
    }
}
"#,
    );
    let b = &files["b.rs"];
    assert!(b.contains("self.m.get(k)"), "{b}");
    assert!(!b.contains(".copied()") && !b.contains(".get(&"), "{b}");
}

#[test]
fn map_written_through_its_module_path_is_the_users_type() {
    let files = project(
        USER_MAP_MODULE,
        r#"
use crate::a

pub fn process(m: a::Map) -> i32 {
    if let Some(v) = m.get(0) {
        v
    } else {
        0
    }
}
"#,
    );
    let b = &files["b.rs"];
    assert!(b.contains("m.get(0_i32)"), "{b}");
    assert!(!b.contains(".copied()") && !b.contains(".get(&"), "{b}");
}

#[test]
fn imported_user_map_keeps_an_owned_key_owned() {
    let files = project(
        r#"
pub struct Key {
    pub id: i32,
    pub label: string,
}
pub struct Map {
    pub keys: Vec<Key>,
    pub n: i32,
}
impl Map {
    pub fn get(self, key: Key) -> Option<i32> {
        self.keys.push(key)
        None
    }
}
"#,
        r#"
use crate::a::Map
use crate::a::Key

pub struct Holder {
    pub m: Map,
}
impl Holder {
    pub fn first(self, k: Key) -> i32 {
        match self.m.get(k) {
            Some(v) => v,
            None => 0,
        }
    }
    pub fn second(self, k: Key) -> i32 {
        let e = self.m.get(k)
        match e {
            Some(v) => v,
            None => 0,
        }
    }
}
pub fn free(m: Map, k: Key) -> i32 {
    match m.get(k) {
        Some(v) => v,
        None => 0,
    }
}
"#,
    );
    let b = &files["b.rs"];
    for call in ["self.m.get(k)", "m.get(k)"] {
        assert!(
            b.contains(call),
            "the owned key must be passed as written (`{call}`):\n{b}"
        );
    }
    assert!(
        !b.contains(".get(&k)") && !b.contains("k.clone()"),
        "no borrow or clone of the key:\n{b}"
    );
}

#[test]
fn map_declared_in_a_module_the_file_does_not_import_is_not_in_scope() {
    let files = project(
        USER_MAP_MODULE,
        r#"
use std::map::Map

pub fn lookup(scores: Map<i32, i32>, key: i32) -> i32 {
    if let Some(v) = scores.get(key) {
        v
    } else {
        0
    }
}
"#,
    );
    let b = &files["b.rs"];
    assert!(
        b.contains(".get(&key)") && b.contains(".copied()"),
        "a homonym declared in another module must not turn the std map into a user type:\n{b}"
    );
}

#[test]
fn std_map_written_with_its_path_stays_the_std_map_in_a_file_declaring_its_own_map() {
    let source = r#"
pub struct Map {
    pub n: i32,
}
impl Map {
    pub fn get(self, key: i32) -> Option<i32> {
        None
    }
}
pub fn lookup(scores: std::map::Map<i32, i32>, key: i32) -> i32 {
    if let Some(v) = scores.get(key) {
        v
    } else {
        0
    }
}
pub fn mine(m: Map) -> i32 {
    if let Some(v) = m.get(0) {
        v
    } else {
        0
    }
}
"#;
    let rust = test_utils::compile_single_result(source).expect("compile");
    assert!(
        rust.contains("scores.get(&key).copied()"),
        "the qualified std map keeps its map handling:\n{rust}"
    );
    assert!(
        rust.contains("m.get(0_i32)"),
        "the declared `Map` is the user's:\n{rust}"
    );
}
