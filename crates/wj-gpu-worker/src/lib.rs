//! The Windjammer GPU worker and its client.
//!
//! A sandboxed `wj` cannot open a GPU device. The worker, started outside the sandbox by the exact command
//! `wj-gpu-worker serve`, runs compute kernels for it over a fixed spool directory: the client writes a job file
//! (validated kernel IR, never code), rings the worker's FIFO, and waits on its own FIFO for the result. The worker
//! trusts nothing a job says: it decodes strictly, validates every operand and bound, caps every size and fails
//! closed, and turns a device failure into a job error.
//!
//! - `kir`: the kernel IR, its validator and its reference semantics.
//! - `proto`: the job and result files.
//! - `spool`: descriptor-relative file and FIFO primitives (unix); `spool_portable`: the same API on `std` files and
//!   share modes (Windows).
//! - `worker`: the `serve` loop and the `Device` trait.
//! - `device`: the `Device` trait a worker serves with (and its plain types).
//! - `lower`: a kernel lowered to WGSL with the exactness guards, and its launch packing.
//! - `gpu` (feature `wgpu`): the real device on `wj_gpu`, with its contract probe.
//! - `fake`: a CPU-backed device with fault modes (tests, and every machine without a GPU route).
//! - `client`: connect, submit, wait.
//! - `caps`: the limits.

pub mod caps;
pub mod device;
pub mod exact;
pub mod fake;
#[cfg(feature = "wgpu")]
pub mod gpu;
pub mod kir;
pub mod lower;
pub mod probe;
pub mod proto;

pub mod spool_common;

// The spool has two implementations of one API: descriptors, FIFOs and `flock` on unix, `std` files and share modes on
// Windows (`spool_portable`). The portable one is also compiled (not used) on unix, so its unit tests run on every
// development machine.
#[cfg(unix)]
pub mod spool;
#[cfg(windows)]
#[path = "spool_portable.rs"]
pub mod spool;
#[cfg(unix)]
#[allow(dead_code, unused_imports)]
mod spool_portable;
// The worker names `spool::Refused`, so the Windows spool must export it as well: a private import there broke the first
// native Windows build. Naming it from outside the module type-checks that on every machine.
#[cfg(unix)]
const _: [spool_portable::Refused; 0] = [];

#[cfg(any(unix, windows))]
pub mod client;
#[cfg(any(unix, windows))]
pub mod home;
#[cfg(any(unix, windows))]
pub mod worker;
