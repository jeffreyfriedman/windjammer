//! wj_gpu: a headless GPU package. `Device` is the whole surface; backends sit behind the `Backend`
//! trait, which carries plain data only (no GPU-library type, gate G6).

// wgpu's handle types nest deeply enough that the auto-trait (Send) check on `WgpuBackend` needs headroom.
#![recursion_limit = "512"]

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
pub use backend::{AdapterCaps, AdapterInfo, Backend, DeviceKind, Limits, PaddedImage};
pub use device::{Device, Handle, RenderPassSpec};
pub use fake::{FakeBackend, FakeEntry, FakeProgram};
