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

// Backstop for the parallelism cap (tests/common/capped.rs): before `main`, while the process is still single
// threaded, export CARGO_BUILD_JOBS and RAYON_NUM_THREADS from RUST_TEST_THREADS, so a spawn that does not go
// through `capped::capped` still inherits its share of the cores. No crate is needed: the platform's own
// initializer list runs the function.
#[path = "common/capped.rs"]
mod capped;

extern "C" fn export_process_caps_at_startup() {
    capped::export_process_caps();
}

#[used]
#[cfg_attr(any(target_os = "linux", target_os = "android", target_os = "freebsd"), link_section = ".init_array")]
#[cfg_attr(target_vendor = "apple", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(windows, link_section = ".CRT$XCU")]
static EXPORT_PROCESS_CAPS: extern "C" fn() = export_process_caps_at_startup;
