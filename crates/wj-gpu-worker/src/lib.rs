//! The Windjammer GPU worker and its client (`internal-docs` design `interp-gpu-worker.md`).
//!
//! A sandboxed `wj` cannot open a GPU device. The worker, started outside the sandbox by the exact command
//! `wj-gpu-worker serve`, runs compute kernels for it over a fixed spool directory: the client writes a job file
//! (validated kernel IR, never code), rings the worker's FIFO, and waits on its own FIFO for the result. The worker
//! trusts nothing a job says: it decodes strictly, validates every operand and bound, caps every size and fails
//! closed, and turns a device failure into a job error.
//!
//! - `kir`: the kernel IR, its validator and its reference semantics.
//! - `proto`: the job and result files.
//! - `spool`: descriptor-relative file and FIFO primitives.
//! - `worker`: the `serve` loop and the `Device` trait.
//! - `residency`: which client holds which buffer on the device, and the caps on that.
//! - `fake`: a CPU-backed device with fault modes (tests, and every machine without a GPU route).
//! - `client`: connect, submit, wait.
//! - `caps`: the limits.

pub mod caps;
pub mod kir;
pub mod proto;

#[cfg(unix)]
pub mod client;
#[cfg(unix)]
pub mod fake;
#[cfg(unix)]
pub(crate) mod residency;
#[cfg(unix)]
pub mod home;
#[cfg(unix)]
pub mod spool;
#[cfg(unix)]
pub mod worker;
