//! G6: no GPU-library type crosses the package boundary.
mod common;
use common::*;
use std::fs;
use std::path::Path;
use wj_gpu::backend::*;
use wj_gpu::Device;

/// A hand-written backend proves the trait is implementable, and object-safe, from plain data alone.
struct Counting {
    calls: u32,
}

impl Backend for Counting {
    fn info(&self) -> AdapterInfo {
        AdapterInfo { name: "Counting".into(), backend: "test".into(), driver: String::new(), kind: DeviceKind::Discrete, native_f64: false }
    }
    fn supports_precise_math(&self) -> bool { true }
    fn create_buffer(&mut self, _k: BufferKind, _s: u64) -> Result<u64, String> { self.calls += 1; Ok(self.calls as u64) }
    fn write_buffer(&mut self, _i: u64, _o: u64, _d: &[u8]) -> Result<(), String> { Ok(()) }
    fn read_buffer(&mut self, _i: u64, _o: u64, l: u64) -> Result<Vec<u8>, String> { Ok(vec![7; l as usize]) }
    fn create_texture(&mut self, _d: &TextureDesc) -> Result<u64, String> { Err("none".into()) }
    fn write_texture(&mut self, _i: u64, _m: u32, _d: &[u8]) -> Result<(), String> { Ok(()) }
    fn read_texture_padded(&mut self, _i: u64, _m: u32) -> Result<PaddedImage, String> { Err("none".into()) }
    fn create_shader(&mut self, _w: &str) -> Result<u64, String> { Err("none".into()) }
    fn create_compute_pipeline(&mut self, _s: u64, _e: &str) -> Result<u64, String> { Err("none".into()) }
    fn create_render_pipeline(&mut self, _d: &RenderPipelineDesc) -> Result<u64, String> { Err("none".into()) }
    fn submit(&mut self, _p: &PassDesc) -> Result<(), String> { Ok(()) }
    fn release(&mut self, _k: ResourceKind, _i: u64) {}
    fn release_all(&mut self) {}
    fn live_resources(&self) -> u64 { self.calls as u64 }
}

#[test]
fn a_plain_data_backend_drives_the_device() {
    let mut d = Device::new(Box::new(Counting { calls: 0 })).unwrap();
    let b = d.create_buffer("storage", 4).unwrap();
    assert_eq!(d.read_buffer(b, 0, 4).unwrap(), vec![7, 7, 7, 7]);
}

#[test]
fn only_the_wgpu_backend_file_names_wgpu() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().unwrap() == "wgpu_backend.rs" {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if code.contains("wgpu::") || code.contains("use wgpu") {
                offenders.push(format!("{}:{}", path.display(), n + 1));
            }
        }
    }
    assert!(offenders.is_empty(), "GPU library types leaked outside wgpu_backend.rs: {:?}", offenders);
}

#[test]
fn public_handles_are_plain_copy_data() {
    fn plain<T: Copy + Send + 'static>() {}
    plain::<wj_gpu::Handle>();
    let mut d = device();
    let h = d.create_buffer("uniform", 16).unwrap();
    let copy = h;
    assert_eq!(h, copy);
}
