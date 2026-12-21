//! wj_gpu: a headless GPU package. `Device` is the whole surface; backends sit behind the `Backend`
//! trait, which carries plain data only (no GPU-library type, gate G6).

// wgpu 29's Send bounds nest deeper than the default limit (the `WgpuBackend: Send` overflow warning).
#![recursion_limit = "256"]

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
#[cfg(feature = "software-adapter-for-tests")]
pub use adapter::pick_adapter_allowing_software;
pub use backend::{AdapterInfo, Backend, ComputeLimits, DeviceKind, Fault, Limits, PaddedImage};
pub use device::{Device, Handle, RenderPassSpec};
pub use fake::{FakeBackend, FakeEntry, FakeProgram};

/// Every adapter `Device::open` chooses from (the same backend set), hardware and software, as plain data, in the
/// order `pick_adapter` ranks for `open`. A wrapper, not a re-export: nothing of `wgpu_backend` is re-exported (gate G6).
#[cfg(feature = "wgpu-backend")]
pub fn list_adapters() -> Vec<AdapterInfo> {
    wgpu_backend::list_adapters()
}
