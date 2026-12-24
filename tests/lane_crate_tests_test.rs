//! A lane's suite shards run `cargo test --test all`, which holds the compiler package's tests only. A member crate's own
//! tests run on a lane only through a step in `scripts/ci/jobs/platform-cfg.steps`, the file every Linux suite run carries
//! on its first shard (`PER_PR_STEPS` in `scripts/wj/ci.wj`). `windjammer-mcp` had no step, and two of its tests stayed red
//! on trunk from the change of the diagnostics schema on.

use std::path::Path;

/// The commands of the steps a Linux runner executes (`[linux:]LABEL|COMMAND`; other OS prefixes are skipped).
fn linux_commands(steps: &str) -> Vec<&str> {
    steps
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with('#')
                && !l.starts_with("windows:")
                && !l.starts_with("macos:")
        })
        .filter_map(|l| l.split_once('|').map(|(_, command)| command))
        .collect()
}

/// `command` runs every test of `krate`: a `cargo test` of that package with no target selection and no name filter.
fn runs_every_test_of(command: &str, krate: &str) -> bool {
    command.split("&&").any(|part| {
        let words: Vec<&str> = part.split_whitespace().collect();
        let cargo_test = words.windows(2).any(|w| w == ["cargo", "test"]);
        let package = words
            .windows(2)
            .any(|w| (w[0] == "-p" || w[0] == "--package") && w[1] == krate);
        let narrowed = words.iter().any(|w| {
            matches!(
                *w,
                "--" | "--test"
                    | "--tests"
                    | "--lib"
                    | "--bin"
                    | "--bins"
                    | "--doc"
                    | "--no-run"
                    | "||"
            )
        });
        cargo_test && package && !narrowed
    })
}

#[test]
fn every_linux_suite_run_runs_the_windjammer_mcp_tests() {
    let steps = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/ci/jobs/platform-cfg.steps"),
    )
    .expect("the per-PR steps file exists");
    let commands = linux_commands(&steps);
    let command = commands
        .iter()
        .find(|c| runs_every_test_of(c, "windjammer-mcp"));
    let command = command.unwrap_or_else(|| {
        panic!("no Linux step runs all of windjammer-mcp's tests: {commands:?}")
    });
    assert!(
        command.contains("WJ_BIN="),
        "the tests spawn `wj`: name this tree's build, or a stale one can be picked up"
    );
}

#[test]
fn a_narrowed_or_foreign_step_does_not_count() {
    let full = "cargo build --bin wj && WJ_BIN=x cargo test --release -p windjammer-mcp";
    assert!(runs_every_test_of(full, "windjammer-mcp"));
    assert!(!runs_every_test_of(full, "windjammer-lsp"));
    for command in [
        "cargo test -p windjammer-mcp --test manifest_test",
        "cargo test -p windjammer-mcp --lib",
        "cargo test -p windjammer-mcp --no-run",
        "cargo test -p windjammer-mcp -- check_code",
        "cargo test -p windjammer-mcp || true",
        "cargo build -p windjammer-mcp",
        "echo cargo && test -p windjammer-mcp",
    ] {
        assert!(!runs_every_test_of(command, "windjammer-mcp"), "{command}");
    }
    assert_eq!(
        linux_commands("# a|b\nwindows:w|x\nmacos:m|y\nlinux:l|z\nany|v\n"),
        ["z", "v"]
    );
}
