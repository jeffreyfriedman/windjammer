//! Consolidated test binary — auto-generated module list from build.rs.
//!
//! All files matching `tests/*_test.rs` or `tests/*_tests.rs` are
//! automatically included. No manual registration needed.
//!
//! This eliminates ~800 separate link operations, reducing full test suite
//! runtime from 14+ minutes to ~2-3 minutes.
//!
//! Run all tests:  cargo test --release --test all
//! Run one module: cargo test --release --test all -- module_name::test_fn

#![allow(clippy::duplicate_mod)]

include!(concat!(env!("OUT_DIR"), "/all_tests_generated.rs"));

// A shared target dir built from another clone can hand this crate the OTHER clone's generated list (cargo reuses a
// build script's output keyed by workspace-relative path), and that list names the other clone's test files. Fail the
// compile loudly instead of silently running the wrong tests.
const fn same_str(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = assert!(
    same_str(ALL_TESTS_SOURCE_ROOT, env!("CARGO_MANIFEST_DIR")),
    "stale generated test list: all_tests_generated.rs was built from another checkout. Rebuild with a private target dir, \
     or clean this crate's build output and rebuild"
);

// A reused test binary is not rebuilt, so the compile-time check above does not run for it; cargo does set
// CARGO_MANIFEST_DIR for the test process, and that is the source root of the clone that asked for this run.
#[test]
fn generated_test_list_is_for_the_running_source_root() {
    if let Ok(running) = std::env::var("CARGO_MANIFEST_DIR") {
        // Canonical paths on both sides (a symlinked checkout path must not false-fail); raw and exact on error.
        let same = match (
            std::fs::canonicalize(ALL_TESTS_SOURCE_ROOT),
            std::fs::canonicalize(&running),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => ALL_TESTS_SOURCE_ROOT == running,
        };
        assert!(
            same,
            "this `all` binary was built from another checkout's generated test list, so its tests are not the ones in \
             this checkout. Rebuild with a private target dir, or clean this crate's build output and rebuild \
             (recorded root {ALL_TESTS_SOURCE_ROOT}, running {running})"
        );
    }
}
