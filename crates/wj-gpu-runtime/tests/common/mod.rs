#![allow(dead_code)]
use wj_gpu::backend::*;
use wj_gpu::{Device, FakeBackend, FakeEntry, FakeProgram};

pub fn info(name: &str, driver: &str, kind: DeviceKind) -> AdapterInfo {
    AdapterInfo { name: name.to_string(), backend: "vulkan".to_string(), driver: driver.to_string(), kind }
}

/// The fake, with exactly the two test shaders registered by identity. Any other source is refused.
pub fn fake() -> FakeBackend {
    FakeBackend::hardware()
        .with_shader(
            COMPUTE_WGSL,
            &[
                ("iota_u32", FakeEntry::Compute(FakeProgram::IotaU32)),
                ("double_u32", FakeEntry::Compute(FakeProgram::DoubleU32)),
            ],
        )
        .with_shader(
            GUARDED_WGSL,
            &[("double_guarded", FakeEntry::Compute(FakeProgram::DoubleU32))],
        )
        .with_shader(
            RENDER_WGSL,
            &[
                ("vs_main", FakeEntry::Vertex),
                ("fs_main", FakeEntry::Fragment),
            ],
        )
}

pub fn device() -> Device {
    Device::new(Box::new(fake())).expect("fake hardware adapter is accepted")
}

/// A backend that accepts anything and checks nothing: whatever `Device` lets through reaches it. A test that
/// still sees an `Err` proves the check lives in `Device`, so every backend inherits it.
pub struct Permissive {
    pub limits: Limits,
    pub reached: u32,
}

impl Default for Permissive {
    fn default() -> Permissive {
        Permissive::new()
    }
}

impl Permissive {
    pub fn new() -> Permissive {
        Permissive { limits: Limits::WEBGPU_DEFAULT, reached: 0 }
    }
}

impl Backend for Permissive {
    fn info(&self) -> AdapterInfo {
        AdapterInfo { name: "Permissive".into(), backend: "test".into(), driver: String::new(), kind: DeviceKind::Discrete }
    }
    fn supports_precise_math(&self) -> bool { true }
    fn supports_native_f64(&self) -> bool { false }
    fn limits(&self) -> Limits { self.limits }
    fn create_buffer(&mut self, _k: BufferKind, _s: u64) -> Result<u64, String> { self.reached += 1; Ok(1) }
    fn write_buffer(&mut self, _i: u64, _o: u64, _d: &[u8]) -> Result<(), String> { self.reached += 1; Ok(()) }
    fn read_buffer(&mut self, _i: u64, _o: u64, _l: u64) -> Result<Vec<u8>, String> { self.reached += 1; Ok(Vec::new()) }
    fn create_texture(&mut self, _d: &TextureDesc) -> Result<u64, String> { self.reached += 1; Ok(2) }
    fn write_texture(&mut self, _i: u64, _m: u32, _d: &[u8]) -> Result<(), String> { self.reached += 1; Ok(()) }
    fn read_texture_padded(&mut self, _i: u64, _m: u32) -> Result<PaddedImage, String> { self.reached += 1; Err("none".into()) }
    fn create_shader(&mut self, _w: &str) -> Result<u64, String> { Ok(3) }
    fn create_compute_pipeline(&mut self, _s: u64, _e: &str) -> Result<u64, String> { Ok(4) }
    fn create_render_pipeline(&mut self, _d: &RenderPipelineDesc) -> Result<u64, String> { Ok(5) }
    fn submit(&mut self, _p: &PassDesc) -> Result<(), String> { self.reached += 1; Ok(()) }
    fn release(&mut self, _k: ResourceKind, _i: u64) {}
    fn release_all(&mut self) {}
    fn live_resources(&self) -> u64 { 0 }
}

pub const COMPUTE_WGSL: &str = "@group(0) @binding(0) var<storage, read_write> data: array<u32>;\n\
@compute @workgroup_size(64) fn iota_u32(@builtin(global_invocation_id) id: vec3<u32>) { data[id.x] = id.x; }\n\
@compute @workgroup_size(64) fn double_u32(@builtin(global_invocation_id) id: vec3<u32>) { data[id.x] = data[id.x] * 2u; }\n";

pub const RENDER_WGSL: &str = "@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }\n\
@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }\n";

pub fn u32s(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Bounds-guarded doubling: safe to dispatch more threads than elements on any real GPU, whose out-of-range
/// access policy (clamp or discard) is unspecified.
pub const GUARDED_WGSL: &str = "@group(0) @binding(0) var<storage, read_write> data: array<u32>;\n\
@compute @workgroup_size(64) fn double_guarded(@builtin(global_invocation_id) id: vec3<u32>) { if (id.x < arrayLength(&data)) { data[id.x] = data[id.x] * 2u; } }\n";

/// True when the owner or CI demands a real GPU: a missing adapter is then a FAILURE, not a skip.
pub fn gpu_required() -> bool {
    matches!(
        std::env::var("WJ_REQUIRE_GPU").as_deref(),
        Ok("1") | Ok("true")
    )
}

/// The real backend on this machine, or `None` (skip) when there is no hardware adapter and no GPU is required.
/// With `WJ_REQUIRE_GPU=1` a missing adapter, or a build without the `wgpu-backend` feature, panics.
/// Built with `software-adapter-for-tests` (debug only), a machine with no hardware adapter uses its software one
/// (lavapipe in CI), so these tests run the real path there instead of skipping.
pub fn real_device() -> Option<Device> {
    #[cfg(feature = "wgpu-backend")]
    {
        #[cfg(feature = "software-adapter-for-tests")]
        let opened = Device::open_allowing_software();
        #[cfg(not(feature = "software-adapter-for-tests"))]
        let opened = Device::open();
        match opened {
            Ok(d) => Some(d),
            Err(e) => {
                assert!(
                    !gpu_required(),
                    "WJ_REQUIRE_GPU=1 but no usable GPU adapter: {}",
                    e
                );
                eprintln!("SKIP (no hardware adapter): {}", e);
                None
            }
        }
    }
    #[cfg(not(feature = "wgpu-backend"))]
    {
        assert!(
            !gpu_required(),
            "WJ_REQUIRE_GPU=1 but wj_gpu was built without the wgpu-backend feature"
        );
        None
    }
}
