#![allow(dead_code)]
use wj_gpu::{AdapterInfo, DeviceKind, Device, FakeBackend};

pub fn info(name: &str, driver: &str, kind: DeviceKind) -> AdapterInfo {
    AdapterInfo { name: name.to_string(), backend: "vulkan".to_string(), driver: driver.to_string(), kind, native_f64: false }
}

pub fn device() -> Device {
    Device::new(Box::new(FakeBackend::hardware())).expect("fake hardware adapter is accepted")
}

pub const COMPUTE_WGSL: &str = "@group(0) @binding(0) var<storage, read_write> data: array<u32>;\n\
@compute @workgroup_size(64) fn iota_u32(@builtin(global_invocation_id) id: vec3<u32>) { data[id.x] = id.x; }\n\
@compute @workgroup_size(64) fn double_u32(@builtin(global_invocation_id) id: vec3<u32>) { data[id.x] = data[id.x] * 2u; }\n";

pub const RENDER_WGSL: &str = "@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }\n\
@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }\n";

pub fn u32s(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
