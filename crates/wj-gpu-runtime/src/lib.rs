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

/// The hardware device: the only way a caller opens one (a later backend swaps in behind this, callers unchanged).
#[cfg(feature = "wgpu-backend")]
pub fn open_hardware() -> Result<Device, String> {
    Device::new(Box::new(wgpu_backend::WgpuBackend::open()?))
}

/// Test-only (feature `software-adapter-for-tests`): like `open_hardware`, but a software adapter is taken when
/// there is no hardware one.
#[cfg(all(feature = "wgpu-backend", feature = "software-adapter-for-tests"))]
pub fn open_allowing_software() -> Result<Device, String> {
    Device::new_allowing_software(Box::new(wgpu_backend::WgpuBackend::open_allowing_software()?))
}

/// Every adapter the system reports, hardware and software, as plain data. A wrapper, not a re-export: nothing of
/// `wgpu_backend` is re-exported (gate G6).
#[cfg(feature = "wgpu-backend")]
pub fn list_adapters() -> Vec<AdapterInfo> {
    wgpu_backend::list_adapters()
}
