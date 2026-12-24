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

//! WJ0003 (rustc E0308): a trait declared in another module takes owned `Graph` and
//! `Vec<int>`. The impl's formals follow the trait (`segment: Graph`), but a call through
//! `self` from an inherent method emitted `self.submit(&body, &inner)`: the per-file
//! analyzer had no declaration for the imported trait, so the impl method's signature in
//! the registry came from its read-only body (borrowed). The trait's declared signature
//! is in the registry and is the contract for every caller.
//! Dogfooding source: a downstream compute project adapters/cpu `CpuRuntime::run_loop` -> `submit`.

#[path = "common/integration_test_helpers.rs"]
mod integration_test_helpers;

use integration_test_helpers::MultiFileTest;

#[test]
fn self_call_to_cross_module_trait_method_passes_owned_args() {
    let mut t = MultiFileTest::new();
    t.add_file(
        "mod.wj",
        r#"
pub mod ports
pub mod backend
"#,
    );
    t.add_file(
        "ports.wj",
        r#"
pub struct Graph {
    pub nodes: Vec<int>,
}

pub trait Runtime {
    fn submit(&mut self, segment: Graph, bindings: Vec<int>) -> Result<(), string>
}
"#,
    );
    t.add_file(
        "backend.wj",
        r#"
use crate::ports::Graph
use crate::ports::Runtime

pub struct Cpu {
    pub executed: int,
}

impl Cpu {
    pub fn run_loop(self, segment: Graph) -> Result<(), string> {
        let body = Graph { nodes: segment.nodes.clone() }
        let inner: Vec<int> = Vec::new()
        self.submit(body.clone(), inner.clone())?
        Ok(())
    }
}

impl Runtime for Cpu {
    fn submit(self, segment: Graph, bindings: Vec<int>) -> Result<(), string> {
        self.executed = self.executed + segment.nodes.len() as int + bindings.len() as int
        Ok(())
    }
}
"#,
    );

    let out = t.compile().expect("multipass compile");
    let rs = out.get("backend.rs").expect("backend.rs");
    assert!(
        rs.contains("segment: Graph, bindings: Vec<i64>"),
        "trait impl formals must follow the trait (owned):\n{rs}"
    );
    assert!(
        !rs.contains("self.submit(&body, &inner)"),
        "call site must pass owned args to the owned trait formals (E0308):\n{rs}"
    );
    t.cargo_check().expect("cargo check fixture");
}
