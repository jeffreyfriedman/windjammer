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

#[cfg(feature = "wgpu-backend")]
pub mod wgpu_backend;

pub use adapter::{check_adapter, pick_adapter};
#[cfg(feature = "software-adapter-for-tests")]
pub use adapter::pick_adapter_allowing_software;
pub use backend::{AdapterInfo, Backend, ComputeLimits, DeviceKind, Fault, PaddedImage};
pub use device::{Device, Handle, RenderPassSpec};
pub use fake::FakeBackend;
