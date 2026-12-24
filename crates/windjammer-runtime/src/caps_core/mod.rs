//! The capability model shared by the compiler and the runtime (ADR-0021).
//!
//! This directory is compiled twice, from this one source: as `windjammer_runtime::caps_core` (what a compiled
//! program checks at run time) and as `windjammer::ir::effect_facts::model` (what the interpreter and `wj check`
//! check). There is no second implementation of path, host or name matching to drift; the conformance vectors
//! in `tests/effects/vectors.json` pin the behavior for the ports that cannot share Rust (Go, JS).
//!
//! Only `std` is used here (and `libc` for the descriptor-relative calls of `fdio`, a dependency of both crates on unix).

#[cfg(unix)]
pub mod fdio;
pub mod grant;
pub mod kind;
pub mod scope_match;

// The system temp directory differs by target: whole items in the platform module, included here so that both crates
// compiling this directory (runtime and compiler) reach the one source (docs/design/platform-boundary.md).
#[path = "../platform_core/temp_dir.rs"]
mod platform_temp;
