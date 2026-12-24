//! Lane-kernel logic that the interpreter and compiled builds share (design `compiled-auto-offload.md` section 2.1).
//! std only, and no wgpu type anywhere in the crate (decision D1).
//!
//! - `resident`: which buffers stay on the device (design `interp-offload-residency-readback.md`, section 5).
//!
//! Planned, not here yet: the kernel IR, its validator, its reference semantics and the cost model.

pub mod resident;
