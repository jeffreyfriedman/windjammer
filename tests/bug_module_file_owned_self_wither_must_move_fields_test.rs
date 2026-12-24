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

//! An undeclared-`self` wither stays `&self` and copies its moved non-Copy fields (SELF-GETTER).
//! A declared `mut self` (a later step) will move them instead.
//!
//! Product `PassBuilder::push_binding(self, …) -> PassBuilder`:
//!   `let mut new_bindings = self.bindings.clone();`
//!   `PassBuilder { graph: self.graph.clone(), bindings: new_bindings,
//!     binding_metas: self.binding_metas.clone(), dependencies: self.dependencies.clone(), … }`
//! Without a declared mode the compiler emits `&self` plus those copies, which compiles for every caller.
//! Distinct from (indexed `src[i].clone().field` per field) and (`self.clone().method()`).

#[path = "common/integration_test_helpers.rs"]
mod integration_test_helpers;

use integration_test_helpers::MultiFileTest;

const SRC: &str = r#"
pub struct Graph {
    pub n: i32,
}

pub struct Builder {
    pub graph: Graph,
    pub items: Vec<i32>,
    pub label: string,
}

impl Builder {
    pub fn push(self, x: i32) -> Builder {
        let mut items = self.items
        items.push(x)
        Builder {
            graph: self.graph,
            items: items,
            label: self.label,
        }
    }
}
"#;

/// Product shape: owned-self wither that only reconstructs via struct lit (no
/// intermediate `let x = self.field`) — PassBuilder::shader / dispatch.
const PRODUCT_SHADER_WITHER: &str = r#"
pub struct Graph {
    pub n: i32,
}

pub struct Builder {
    pub graph: Graph,
    pub items: Vec<i32>,
    pub label: string,
}

impl Builder {
    pub fn with_label(self, label: string) -> Builder {
        Builder {
            graph: self.graph,
            items: self.items,
            label: label,
        }
    }
}
"#;

#[test]
fn module_file_owned_self_wither_must_move_fields() {
    let mut test = MultiFileTest::new();
    test.add_file("lib.wj", SRC);
    let map = test.compile().expect("compile");
    let rs = map.get("lib.rs").expect("lib.rs");
    eprintln!("MultiFile lib.rs:\n{rs}");
    // SELF-GETTER (docs/design/ownership-receiver-and-unused-formal-assessment.md, Question A): an undeclared `self` wither is
    // `&self` and copies the moved fields; a declared `mut self` (step 2) will regain the
    // move-without-copy assertion.
    assert!(
        rs.contains("pub fn push(&self"),
        "undeclared-self wither must stay &self (SELF-GETTER):\n{rs}"
    );
    assert!(
        rs.contains("self.items.clone()") && rs.contains("self.label.clone()"),
        "undeclared-self wither must copy the moved non-Copy fields (`Graph` is inferred Copy):\n{rs}"
    );
    test.cargo_check().expect("cargo-check");
}

#[test]
fn module_file_struct_lit_only_wither_must_move_fields() {
    let mut test = MultiFileTest::new();
    test.add_file("lib.wj", PRODUCT_SHADER_WITHER);
    let map = test.compile().expect("struct-lit wither compile");
    let rs = map.get("lib.rs").expect("lib.rs");
    eprintln!("struct-lit wither lib.rs:\n{rs}");
    // SELF-GETTER (docs/design/ownership-receiver-and-unused-formal-assessment.md, Question A): same split as above; step 2 (`mut self`)
    // will regain the owned assertion.
    assert!(
        rs.contains("pub fn with_label(&self"),
        "undeclared-self struct-lit wither must stay &self (SELF-GETTER):\n{rs}"
    );
    assert!(
        rs.contains("self.items.clone()"),
        "undeclared-self struct-lit wither must copy the moved non-Copy fields (`Graph` is inferred Copy):\n{rs}"
    );
    test.cargo_check()
        .expect("struct-lit wither cargo-check");
}
