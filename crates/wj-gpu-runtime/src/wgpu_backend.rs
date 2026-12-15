//! The real backend (wgpu). M2 status: adapter enumeration and selection are written; resource
//! creation, readback and pass submission return a clear `Err` until the build-slot session wires
//! them (see VERIFY.md, "Not done"). Everything above the `Backend` trait is already covered by the
//! fake-backend gates, so wiring this file changes no gate.
//!
//! This is the only file that may name `wgpu::` types (gate G6 greps for it).

use crate::adapter::pick_adapter;
use crate::backend::*;

fn convert_kind(t: wgpu::DeviceType) -> DeviceKind {
    match t {
        wgpu::DeviceType::DiscreteGpu => DeviceKind::Discrete,
        wgpu::DeviceType::IntegratedGpu => DeviceKind::Integrated,
        wgpu::DeviceType::VirtualGpu => DeviceKind::Virtual,
        wgpu::DeviceType::Cpu => DeviceKind::Cpu,
        _ => DeviceKind::Other,
    }
}

fn convert_info(i: &wgpu::AdapterInfo) -> AdapterInfo {
    AdapterInfo {
        name: i.name.clone(),
        backend: format!("{:?}", i.backend).to_lowercase(),
        driver: format!("{} {}", i.driver, i.driver_info).trim().to_string(),
        kind: convert_kind(i.device_type),
    }
}

pub struct WgpuBackend {
    info: AdapterInfo,
    _adapter: wgpu::Adapter,
}

impl WgpuBackend {
    /// Enumerate every adapter, refuse software ones, pick the best hardware one (gate G2).
    pub fn open() -> Result<WgpuBackend, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
        let infos: Vec<AdapterInfo> = adapters.iter().map(|a| convert_info(&a.get_info())).collect();
        let best = pick_adapter(&infos)?;
        let adapter = adapters.into_iter().nth(best).ok_or("adapter list changed during selection")?;
        Ok(WgpuBackend { info: infos[best].clone(), _adapter: adapter })
    }
}

fn pending<T>(what: &str) -> Result<T, String> {
    Err(format!("wgpu backend: {} is not wired yet (M2 verify session)", what))
}

impl Backend for WgpuBackend {
    fn info(&self) -> AdapterInfo {
        self.info.clone()
    }
    fn supports_precise_math(&self) -> bool {
        false
    }
    fn create_buffer(&mut self, _k: BufferKind, _s: u64) -> Result<u64, String> {
        pending("create_buffer")
    }
    fn write_buffer(&mut self, _i: u64, _o: u64, _d: &[u8]) -> Result<(), String> {
        pending("write_buffer")
    }
    fn read_buffer(&mut self, _i: u64, _o: u64, _l: u64) -> Result<Vec<u8>, String> {
        pending("read_buffer")
    }
    fn create_texture(&mut self, _d: &TextureDesc) -> Result<u64, String> {
        pending("create_texture")
    }
    fn write_texture(&mut self, _i: u64, _m: u32, _d: &[u8]) -> Result<(), String> {
        pending("write_texture")
    }
    fn read_texture_padded(&mut self, _i: u64, _m: u32) -> Result<PaddedImage, String> {
        pending("read_texture_padded")
    }
    fn create_shader(&mut self, _w: &str) -> Result<u64, String> {
        pending("create_shader")
    }
    fn create_compute_pipeline(&mut self, _s: u64, _e: &str) -> Result<u64, String> {
        pending("create_compute_pipeline")
    }
    fn create_render_pipeline(&mut self, _d: &RenderPipelineDesc) -> Result<u64, String> {
        pending("create_render_pipeline")
    }
    fn submit(&mut self, _p: &PassDesc) -> Result<(), String> {
        pending("submit")
    }
    fn release(&mut self, _k: ResourceKind, _i: u64) {}
    fn release_all(&mut self) {}
    fn live_resources(&self) -> u64 {
        0
    }
}
