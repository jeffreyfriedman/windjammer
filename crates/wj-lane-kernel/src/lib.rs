//! Lane-kernel logic that the interpreter and compiled builds share (design `compiled-auto-offload.md` section 2.1).
//! std only, and no wgpu type anywhere in the crate (decision D1).
//!
//! - `resident`: which buffers stay on the device (design `interp-offload-residency-readback.md`, section 5).
//!
//! This crate is runtime only. The device kernel IR, its validator and its reference semantics are KIR v2 in
//! `crates/wj-kir`. Planned here, not here yet: the cost model.

pub mod resident;
