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
))]

//! `wj test` builds every test file into one shared output directory, one after another. A later
//! build skips the analysis of a module an earlier build already generated, and takes that module's
//! converged signatures from its `.wj.meta`. When no current sidecar comes back, the module must be
//! analyzed again: skipping it left its declaration stubs (every value formal owned) in the
//! registry, so a caller in another file solved its own formals against them. Regression: the
//! `to_world(input)` forwarder emitted `input: Input` when the callee's module was built first and
//! `input: &Input` when it was not, and the call into the borrowing callee was E0308.

use std::path::Path;
use std::process::Command;

const WORLD: &str = r#"pub struct Input {
    pub kind: string,
}

pub struct State {
    pub n: int,
}

pub fn step(state: State, input: Input) -> State {
    if input.kind == "go" {
        return State { n: state.n + 1 }
    }
    state
}
"#;

const HOST: &str = r#"use world

pub struct Run {
    pub world: world::State,
}

impl Run {
    pub fn to_world(self, input: world::Input) {
        self.world = world::step(self.world, input)
    }
}

fn main() {
    let mut r = Run { world: world::State { n: 0 } }
    r.to_world(world::Input { kind: "go" })
    println("${r.world.n}")
}
"#;

/// Build each entry file of `order` in turn into the same output directory (as `wj test` does) with a private
/// cache root, and return the emitted `to_world` and `step` signature lines.
fn build_in_order(order: &[&str]) -> Vec<String> {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = tmp.path().join("src_tree");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("world.wj"), WORLD).unwrap();
    std::fs::write(src.join("host.wj"), HOST).unwrap();
    let out = tmp.path().join("out");
    let cache = tmp.path().join("cache");
    for entry in order {
        let o = Command::new(env!("CARGO_BIN_EXE_wj"))
            .current_dir(&src)
            .env("WJ_CARGO_TARGET_ROOT", &cache)
            .args(["build", entry, "-o"])
            .arg(&out)
            .args(["--no-cargo", "--no-lint"])
            .output()
            .unwrap();
        assert!(o.status.success(), "wj build {entry} failed: {}", String::from_utf8_lossy(&o.stderr));
    }
    signature_lines(&out)
}

fn signature_lines(out: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    for file in ["host.rs", "world.rs"] {
        let text = std::fs::read_to_string(out.join(file)).unwrap_or_default();
        lines.extend(
            text.lines()
                .map(str::trim)
                .filter(|l| l.contains("fn to_world(") || l.contains("fn step(") || l.contains("world::step("))
                .map(|l| format!("{file}: {l}")),
        );
    }
    lines
}

#[test]
fn skipped_callee_module_keeps_converged_formals_in_both_build_orders() {
    let caller_alone = build_in_order(&["host.wj"]);
    let callee_first = build_in_order(&["world.wj", "host.wj"]);
    let caller_first = build_in_order(&["host.wj", "world.wj", "host.wj"]);
    assert!(
        caller_alone.iter().any(|l| l.contains("fn to_world(&mut self, input: &world::Input)")),
        "a clean build borrows the forwarded formal: {caller_alone:#?}"
    );
    assert_eq!(caller_alone, callee_first, "building the callee's module first changed the emitted signatures");
    assert_eq!(caller_alone, caller_first, "rebuilding after the callee's module changed the emitted signatures");
}
