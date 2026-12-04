#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! The browser playground (ADR-0034, `crates/windjammer-playground`) links this library with
//! `default-features = false`: no `jit`, no `cli`. An item declared under `#[cfg(feature = "jit")]` and used outside
//! that cfg compiles in every default build and breaks only the playground, which nothing but a wasm build of the
//! playground shows (the `units` field of `OsrSite`, read by `defer_to_body`, did so in 0.50.0-rc.5). This gate checks
//! the playground crate for wasm32-unknown-unknown when that target is installed, and the library with the playground's
//! feature set for the host otherwise, so a feature-gated item used ungated fails here.

use std::path::Path;
use std::process::Command;

fn wasm32_installed() -> bool {
    Command::new("rustc")
        .args(["--print", "target-libdir", "--target", "wasm32-unknown-unknown"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| Path::new(String::from_utf8_lossy(&o.stdout).trim()).is_dir())
}

#[test]
fn the_library_compiles_with_the_playground_feature_set() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut cmd = Command::new("cargo");
    cmd.args(["check", "--quiet", "--manifest-path"])
        // a target directory of its own: this check never waits on, or invalidates, the build that runs the tests
        .env("CARGO_TARGET_DIR", Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-default-features-check"));
    // the playground crate itself where its target is installed: the library without default features, plus the
    // playground's own wasm32 dependencies (a seeded `getrandom`); the library alone for the host otherwise
    let what = if wasm32_installed() {
        // from its directory, as book.yml builds it: its `.cargo/config.toml` selects the seeded `getrandom` backend
        let playground = root.join("crates/windjammer-playground");
        cmd.arg(playground.join("Cargo.toml")).args(["--target", "wasm32-unknown-unknown"]).current_dir(&playground);
        "the playground crate for wasm32-unknown-unknown"
    } else {
        cmd.arg(root.join("Cargo.toml")).args(["--lib", "--no-default-features"]);
        "the library without default features (host; the wasm32-unknown-unknown target is not installed)"
    };
    let out = cmd.output().expect("run cargo check");
    assert!(
        out.status.success(),
        "{what} does not compile; the playground build is broken:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
