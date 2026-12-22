//! wj_gpu: a headless GPU package. `Device` is the whole surface; backends sit behind the `Backend`
//! trait, which carries plain data only (no GPU-library type, gate G6).

// wgpu's handle types nest deeply enough that the auto-trait (Send) check on `WgpuBackend` needs headroom.
#![recursion_limit = "512"]

// The software-adapter switch exists so a GPU-less CI lane can run the real path. A shipped binary must never be able
// to pick lavapipe or WARP, so a release build with the switch on does not compile.
#[cfg(all(feature = "software-adapter-for-tests", not(debug_assertions)))]
compile_error!(
    "wj_gpu feature `software-adapter-for-tests` is for debug test builds only; build without it, or without --release"
);

// The same rule for the switch that lists non-conformant drivers.
#[cfg(all(feature = "noncompliant-adapter-for-tests", not(debug_assertions)))]
compile_error!(
    "wj_gpu feature `noncompliant-adapter-for-tests` is for debug test builds only; build without it, or without --release"
);

pub mod adapter;
pub mod backend;
pub mod device;
pub mod fake;
pub mod formats;
pub mod readback;

// Private on purpose: the real backend is reachable only through `Device::open`, so nothing it exposes
// is public API (gate G6).
#[cfg(feature = "wgpu-backend")]
mod wgpu_backend;

pub use adapter::{check_adapter, pick_adapter};
pub use backend::{AdapterCaps, AdapterInfo, Backend, DeviceKind, Fault, Limits, PaddedImage};
pub use device::{Device, Handle, RenderPassSpec};
pub use fake::{FakeBackend, FakeEntry, FakeProgram};
