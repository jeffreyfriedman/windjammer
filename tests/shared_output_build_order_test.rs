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
        assert!(
            o.status.success(),
            "wj build {entry} failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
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
                .filter(|l| {
                    l.contains("fn to_world(")
                        || l.contains("fn step(")
                        || l.contains("world::step(")
                })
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
        caller_alone
            .iter()
            .any(|l| l.contains("fn to_world(&mut self, input: &world::Input)")),
        "a clean build borrows the forwarded formal: {caller_alone:#?}"
    );
    assert_eq!(
        caller_alone, callee_first,
        "building the callee's module first changed the emitted signatures"
    );
    assert_eq!(
        caller_alone, caller_first,
        "rebuilding after the callee's module changed the emitted signatures"
    );
}

// A package, so a skipped module's recorded signatures come back from `.wj-cache`. `board::step` is a homonym of
// `world::step` whose formal at the same index is forwarded to a function that consumes it: the bare-pass prediction
// reads that body for `world::step`. The prediction must not move the formal of a module already emitted.
const BOARD: &str = r#"pub struct State {
    pub cards: Vec<int>,
}

pub struct Input {
    pub kind: string,
}

pub fn step(data: int, state: State, input: Input) -> State {
    apply(data, state, input)
}

fn apply(data: int, state: State, input: Input) -> State {
    let mut s = state
    if input.kind == "add" { s.cards.push(data) }
    s
}
"#;

const WORLD_TEST: &str = r#"use world

@test
fn world_steps() {
    let s = world::step(world::State { n: 0 }, world::Input { kind: "go" })
    assert_eq(s.n, 1)
}
"#;

const BOARD_TEST: &str = r#"use board

@test
fn board_steps() {
    let s = board::step(1, board::State { cards: [] }, board::Input { kind: "add" })
    assert_eq(s.cards.len(), 1)
}
"#;

const HOST_TEST: &str = r#"use host
use world
use board

@test
fn host_steps() {
    let mut r = host::Run { world: world::State { n: 0 } }
    r.to_world(world::Input { kind: "go" })
    assert_eq(r.world.n, 1)
}
"#;

/// Build `entries` in turn into one output directory, with the homonym module named `board_module`.
fn build_package_in_order(entries: &[&str], board_module: &str) -> Vec<String> {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = tmp.path().join("pkg");
    std::fs::create_dir_all(&src).unwrap();
    let host = HOST.replace("fn main()", "pub fn demo()");
    let renamed = |text: &str| {
        text.replace("use board", &format!("use {board_module}"))
            .replace("board::", &format!("{board_module}::"))
    };
    for (name, text) in [
        (
            "wj.toml",
            "[package]\nname = \"order\"\nversion = \"0.1.0\"\n",
        ),
        ("world.wj", WORLD),
        ("host.wj", host.as_str()),
        ("world_test.wj", WORLD_TEST),
        (&format!("{board_module}.wj"), BOARD),
        ("board_test.wj", &renamed(BOARD_TEST)),
        ("host_test.wj", &renamed(HOST_TEST)),
    ] {
        std::fs::write(src.join(name), text).unwrap();
    }
    let out = tmp.path().join("out");
    for entry in entries {
        let o = Command::new(env!("CARGO_BIN_EXE_wj"))
            .current_dir(&src)
            .env("WJ_CARGO_TARGET_ROOT", tmp.path().join("cache"))
            .args(["build", entry, "-o"])
            .arg(&out)
            .args(["--no-cargo", "--no-lint"])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "wj build {entry} failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    signature_lines(&out)
}

#[test]
fn a_homonym_body_never_moves_a_formal_of_a_module_already_emitted() {
    for board_module in ["board", "zboard"] {
        let alone = build_package_in_order(&["host_test.wj"], board_module);
        assert!(
            alone
                .iter()
                .any(|l| l.contains("fn to_world(&mut self, input: &world::Input)")),
            "a clean build borrows the forwarded formal: {alone:#?}"
        );
        for order in [
            &["world_test.wj", "host_test.wj"][..],
            &["board_test.wj", "host_test.wj"],
            &["board_test.wj", "world_test.wj", "host_test.wj"],
            &["world_test.wj", "board_test.wj", "host_test.wj"],
            &["host_test.wj", "world_test.wj", "host_test.wj"],
        ] {
            assert_eq!(
                alone,
                build_package_in_order(order, board_module),
                "{board_module} built in the order {order:?}"
            );
        }
    }
}
