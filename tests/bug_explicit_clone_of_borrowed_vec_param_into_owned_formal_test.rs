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

//! WJ0003 (rustc E0308): a `Vec` parameter that ownership inference emits as `&Vec<T>`
//! (the function only reads it) and is passed as `inner.clone()` to an owned `Vec<T>`
//! formal lost its `.clone()`: the call emitted `self.submit(inner)`, a `&Vec<i64>` where
//! `Vec<i64>` is expected. The move-instead-of-clone rewrite (P3.353) is valid only for a
//! binding that owns its value; for a borrowed binding the `.clone()` is the conversion.
//! Same shape for a trait method, an inherent method and a free function.
//! The shape comes from a CPU-runtime `run_loop` -> `submit` dispatch loop.

#[path = "common/integration_test_helpers.rs"]
mod integration_test_helpers;

use integration_test_helpers::MultiFileTest;

#[test]
fn explicit_clone_of_borrowed_vec_param_into_owned_formal_is_kept() {
    let mut t = MultiFileTest::new();
    t.add_file(
        "mod.wj",
        r#"
pub mod backend
"#,
    );
    t.add_file(
        "backend.wj",
        r#"
pub trait Runner {
    fn submit(&mut self, binds: Vec<int>) -> int
}

pub struct Cpu {
    pub count: int,
    pub kept: Vec<int>,
}

pub struct Bag {
    pub items: Vec<int>,
}

impl Cpu {
    pub fn run_loop(self, inner: Vec<int>) -> int {
        self.submit(inner.clone())
    }

    pub fn run_inherent(self, inner: Vec<int>) -> int {
        self.consume(inner.clone())
    }

    fn consume(self, binds: Vec<int>) -> int {
        self.kept = binds
        self.count
    }
}

impl Runner for Cpu {
    fn submit(self, binds: Vec<int>) -> int {
        self.count = self.count + binds.len() as int
        self.count
    }
}

pub fn take(binds: Vec<int>) -> Bag {
    Bag { items: binds }
}

pub fn run_free(inner: Vec<int>) -> Bag {
    take(inner.clone())
}
"#,
    );

    let out = t.compile().expect("multipass compile");
    let rs = out.get("backend.rs").expect("backend.rs");
    assert_eq!(
        rs.matches("inner: &Vec<i64>").count(),
        3,
        "the premise: all three `inner` params are emitted as `&Vec<i64>`:\n{rs}"
    );
    for (callee_call, label) in [
        ("self.submit(inner", "trait method"),
        ("self.consume(inner", "inherent method"),
        ("take(inner", "free function"),
    ] {
        assert!(
            rs.contains(&format!("{callee_call}.clone())")),
            "{label}: a borrowed `&Vec` param passed to an owned `Vec` formal must keep `.clone()`:\n{rs}"
        );
        assert!(
            !rs.contains(&format!("{callee_call})")),
            "{label}: a borrowed `&Vec` param must not be passed bare to an owned `Vec` formal:\n{rs}"
        );
    }
    t.cargo_check().expect("cargo check fixture");
}
