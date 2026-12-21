//! The real backend (wgpu). Compute is wired: storage and uniform buffers, upload, readback, WGSL shaders, compute
//! pipelines (layout from the shader) and compute passes, with every wait on the GPU bounded (`set_wait_limit`) and
//! device loss, timeouts and out-of-memory reported as a `Fault`. Textures and render passes still return a clear
//! `Err` (the GPU worker needs compute only); the fake-backend gates cover everything above the `Backend` trait.
//!
//! This is the only file that may name `wgpu::` types, and the module is private: `Device::open` is the
//! only way in. Gate G6 scans every public declaration of every source file for GPU-library names.

use crate::adapter::pick_adapter;
use crate::backend::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn convert_kind(t: wgpu::DeviceType) -> DeviceKind {
    match t {
        wgpu::DeviceType::DiscreteGpu => DeviceKind::Discrete,
        wgpu::DeviceType::IntegratedGpu => DeviceKind::Integrated,
        wgpu::DeviceType::VirtualGpu => DeviceKind::Virtual,
        wgpu::DeviceType::Cpu => DeviceKind::Cpu,
        _ => DeviceKind::Other,
    }
}

/// The features a native-f64 kernel needs: 64-bit floats, and 64-bit integers for their bit casts.
fn f64_features() -> wgpu::Features {
    wgpu::Features::SHADER_F64 | wgpu::Features::SHADER_INT64
}

fn convert_info(a: &wgpu::Adapter) -> AdapterInfo {
    let i = a.get_info();
    AdapterInfo {
        name: i.name.clone(),
        backend: format!("{:?}", i.backend).to_lowercase(),
        driver: format!("{} {}", i.driver, i.driver_info).trim().to_string(),
        kind: convert_kind(i.device_type),
        native_f64: a.features().contains(f64_features()),
    }
}

/// The instance descriptor: wgpu's defaults narrowed by the `WGPU_BACKEND` environment variable, plus (feature `noncompliant-adapter-for-tests` only) the flag that lists
/// non-conformant drivers such as Mesa dzn.
pub(crate) fn instance_descriptor() -> wgpu::InstanceDescriptor {
    #[allow(unused_mut)]
    let mut d = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    #[cfg(feature = "noncompliant-adapter-for-tests")]
    d.flags.insert(wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER);
    d
}

fn instance() -> wgpu::Instance {
    wgpu::Instance::new(instance_descriptor())
}

/// The backend set both `list_adapters` and `open` enumerate (Metal, Vulkan, DX12: no GL compute path), so the index
/// `pick_adapter(&list_adapters())` gives is the adapter `open` picks. Every `enumerate_adapters` call names this.
fn backends() -> wgpu::Backends {
    wgpu::Backends::PRIMARY
}

/// Every adapter `open` chooses from on this machine, software ones included (`pick_adapter` refuses those).
pub fn list_adapters() -> Vec<AdapterInfo> {
    pollster::block_on(instance().enumerate_adapters(backends())).iter().map(convert_info).collect()
}

struct Buf {
    buffer: wgpu::Buffer,
    size: u64,
}

pub struct WgpuBackend {
    info: AdapterInfo,
    compute_limits: ComputeLimits,
    limits: Limits,
    _adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    next: u64,
    buffers: HashMap<u64, Buf>,
    shaders: HashMap<u64, wgpu::ShaderModule>,
    pipelines: HashMap<u64, wgpu::ComputePipeline>,
    wait_limit: Option<Duration>,
    fault: Option<Fault>,
    lost: Arc<AtomicBool>,
    /// Errors no scope caught (wgpu would panic on them by default).
    uncaptured: Arc<Mutex<Option<String>>>,
}

impl WgpuBackend {
    /// Enumerate the primary backends (Metal, Vulkan, DX12), refuse software adapters, pick the best hardware
    /// one (gate G2), and open it with native f64 when the adapter has it. The `WGPU_BACKEND` environment variable
    /// narrows the backend set, which is how a machine with several graphics stacks is steered.
    pub fn open() -> Result<WgpuBackend, String> {
        Self::open_with(false)
    }

    /// Test-only (feature `software-adapter-for-tests`): like `open`, but a software adapter is taken when there is
    /// no hardware one. Reached only by an explicit call.
    #[cfg(feature = "software-adapter-for-tests")]
    pub fn open_allowing_software() -> Result<WgpuBackend, String> {
        Self::open_with(true)
    }

    fn open_with(software_ok: bool) -> Result<WgpuBackend, String> {
        let instance = instance();
        let adapters = pollster::block_on(instance.enumerate_adapters(backends()));
        let infos: Vec<AdapterInfo> = adapters.iter().map(convert_info).collect();
        #[cfg(feature = "software-adapter-for-tests")]
        let best = if software_ok { crate::adapter::pick_adapter_allowing_software(&infos)? } else { pick_adapter(&infos)? };
        #[cfg(not(feature = "software-adapter-for-tests"))]
        let best = {
            let _ = software_ok;
            pick_adapter(&infos)?
        };
        let adapter = adapters.into_iter().nth(best).ok_or("adapter list changed during selection")?;
        let info = infos[best].clone();
        let features = if info.native_f64 { f64_features() } else { wgpu::Features::empty() };
        // the adapter's own limits: kernels bind large storage buffers
        let desc = wgpu::DeviceDescriptor {
            label: Some("wj_gpu"),
            required_features: features,
            required_limits: adapter.limits(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).map_err(|e| format!("request_device: {e}"))?;
        let lost = Arc::new(AtomicBool::new(false));
        let l = lost.clone();
        device.set_device_lost_callback(move |_reason, _msg| l.store(true, Ordering::SeqCst));
        let uncaptured: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let u = uncaptured.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            if let Ok(mut slot) = u.lock() {
                slot.get_or_insert_with(|| e.to_string());
            }
        }));
        let al = adapter.limits();
        let compute_limits = ComputeLimits {
            max_storage_buffers_per_shader_stage: al.max_storage_buffers_per_shader_stage,
            max_uniform_buffer_binding_size: al.max_uniform_buffer_binding_size,
        };
        let limits = Limits {
            max_buffer_size: al.max_buffer_size,
            max_texture_dimension: al.max_texture_dimension_2d,
            max_workgroups_per_dimension: al.max_compute_workgroups_per_dimension,
        };
        Ok(WgpuBackend {
            info,
            compute_limits,
            limits,
            _adapter: adapter,
            device,
            queue,
            next: 1,
            buffers: HashMap::new(),
            shaders: HashMap::new(),
            pipelines: HashMap::new(),
            wait_limit: None,
            fault: None,
            lost,
            uncaptured,
        })
    }

    fn fresh(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    fn fail<T>(&mut self, f: Fault, what: &str) -> Result<T, String> {
        self.fault = Some(f);
        Err(format!("wgpu backend: {what}: {f:?}"))
    }

    fn check_lost(&mut self) -> Result<(), String> {
        if self.lost.load(Ordering::SeqCst) {
            return self.fail(Fault::Lost, "the device was lost");
        }
        Ok(())
    }

    /// Run `f` inside out-of-memory and validation error scopes; an error caught there is this call's `Err`.
    fn scoped<T>(&mut self, what: &str, f: impl FnOnce(&mut Self) -> T) -> Result<T, String> {
        self.check_lost()?;
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let val = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let out = f(self);
        let v = pollster::block_on(val.pop());
        let o = pollster::block_on(oom.pop());
        if o.is_some() {
            return self.fail(Fault::OutOfMemory, what);
        }
        if let Some(e) = v {
            return Err(format!("wgpu backend: {what}: {e}"));
        }
        if let Some(e) = self.uncaptured.lock().ok().and_then(|mut s| s.take()) {
            return Err(format!("wgpu backend: {what}: {e}"));
        }
        self.check_lost()?;
        Ok(out)
    }

    /// Wait for the queue, within the wait limit.
    fn wait(&mut self, what: &str) -> Result<(), String> {
        let r = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: self.wait_limit });
        self.check_lost()?;
        match r {
            Ok(_) => Ok(()),
            Err(wgpu::PollError::Timeout) => self.fail(Fault::Timeout, what),
            Err(e) => Err(format!("wgpu backend: {what}: {e}")),
        }
    }
}

fn pending<T>(what: &str) -> Result<T, String> {
    Err(format!("wgpu backend: {} is not wired yet (compute only)", what))
}

impl Backend for WgpuBackend {
    fn info(&self) -> AdapterInfo {
        self.info.clone()
    }
    fn compute_limits(&self) -> ComputeLimits {
        self.compute_limits
    }
    /// The workspace carries the precise-math patches (naga: SPIR-V NoContraction, HLSL `precise`; wgpu-hal: Metal
    /// safe math). Whether a device honors them is the job of each caller's own contract probe.
    fn supports_precise_math(&self) -> bool {
        true
    }
    fn supports_native_f64(&self) -> bool {
        self.info.native_f64
    }
    fn limits(&self) -> Limits {
        self.limits
    }
    fn create_buffer(&mut self, kind: BufferKind, size: u64) -> Result<u64, String> {
        let usage = match kind {
            BufferKind::Storage => wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            BufferKind::Uniform => wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            BufferKind::Index => wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            BufferKind::Vertex => wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        };
        // wgpu wants sizes in whole 4-byte words; the extra bytes are never read back
        let padded = size.max(4).div_ceil(4) * 4;
        let buffer = self.scoped("create_buffer", |b| {
            b.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: padded, usage, mapped_at_creation: false })
        })?;
        let id = self.fresh();
        self.buffers.insert(id, Buf { buffer, size });
        Ok(id)
    }
    fn write_buffer(&mut self, id: u64, offset: u64, data: &[u8]) -> Result<(), String> {
        let b = self.buffers.get(&id).ok_or("no such buffer")?;
        if offset.checked_add(data.len() as u64).is_none_or(|end| end > b.size) {
            return Err("write_buffer past the end of the buffer".to_string());
        }
        if !offset.is_multiple_of(4) {
            return Err("write_buffer offset must be a multiple of 4".to_string());
        }
        let mut bytes = data.to_vec();
        bytes.resize(data.len().div_ceil(4) * 4, 0);
        let buffer = b.buffer.clone();
        self.scoped("write_buffer", |s| s.queue.write_buffer(&buffer, offset, &bytes))
    }
    fn read_buffer(&mut self, id: u64, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        let b = self.buffers.get(&id).ok_or("no such buffer")?;
        if offset.checked_add(len).is_none_or(|end| end > b.size) {
            return Err("read_buffer past the end of the buffer".to_string());
        }
        if !offset.is_multiple_of(4) {
            return Err("read_buffer offset must be a multiple of 4".to_string());
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let src = b.buffer.clone();
        let span = len.div_ceil(4) * 4;
        let staging = self.scoped("read_buffer", |s| {
            let staging = s.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("wj_gpu readback"),
                size: span,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut enc = s.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            enc.copy_buffer_to_buffer(&src, offset, &staging, 0, span);
            s.queue.submit([enc.finish()]);
            staging
        })?;
        let mapped: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
        let m = mapped.clone();
        staging.map_async(wgpu::MapMode::Read, .., move |r| {
            if let Ok(mut slot) = m.lock() {
                *slot = Some(r.map_err(|e| e.to_string()));
            }
        });
        self.wait("read_buffer")?;
        let state = mapped.lock().ok().and_then(|mut s| s.take());
        match state {
            Some(Ok(())) => {}
            Some(Err(e)) => return Err(format!("wgpu backend: read_buffer map: {e}")),
            None => return self.fail(Fault::Timeout, "read_buffer map did not finish"),
        }
        let out = staging.get_mapped_range(..)[..len as usize].to_vec();
        staging.unmap();
        Ok(out)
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
    fn create_shader(&mut self, wgsl: &str) -> Result<u64, String> {
        let module = self.scoped("create_shader", |s| {
            s.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("wj_gpu"),
                source: wgpu::ShaderSource::Wgsl(wgsl.to_string().into()),
            })
        })?;
        let id = self.fresh();
        self.shaders.insert(id, module);
        Ok(id)
    }
    fn create_compute_pipeline(&mut self, shader: u64, entry: &str) -> Result<u64, String> {
        let module = self.shaders.get(&shader).ok_or("no such shader")?.clone();
        let pipeline = self.scoped("create_compute_pipeline", |s| {
            s.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("wj_gpu"),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        })?;
        let id = self.fresh();
        self.pipelines.insert(id, pipeline);
        Ok(id)
    }
    fn create_render_pipeline(&mut self, _d: &RenderPipelineDesc) -> Result<u64, String> {
        pending("create_render_pipeline")
    }
    fn submit(&mut self, pass: &PassDesc) -> Result<(), String> {
        let PassKind::Compute { pipeline } = pass.kind else { return pending("render passes") };
        let pipeline = self.pipelines.get(&pipeline).ok_or("no such compute pipeline")?.clone();
        let mut groups: Vec<u32> = pass.binds.iter().map(|b| b.group).collect();
        groups.sort_unstable();
        groups.dedup();
        let mut bound: Vec<(u32, Vec<(u32, wgpu::Buffer)>)> = Vec::new();
        for g in groups {
            let mut entries = Vec::new();
            for b in pass.binds.iter().filter(|b| b.group == g) {
                match b.target {
                    BindTarget::Buffer(id) => entries.push((b.binding, self.buffers.get(&id).ok_or("no such buffer")?.buffer.clone())),
                    _ => return pending("texture and sampler bindings"),
                }
            }
            bound.push((g, entries));
        }
        self.scoped("submit", |s| {
            let groups: Vec<(u32, wgpu::BindGroup)> = bound
                .iter()
                .map(|(g, entries)| {
                    let layout = pipeline.get_bind_group_layout(*g);
                    let entries: Vec<wgpu::BindGroupEntry> =
                        entries.iter().map(|(binding, buf)| wgpu::BindGroupEntry { binding: *binding, resource: buf.as_entire_binding() }).collect();
                    (*g, s.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &layout, entries: &entries }))
                })
                .collect();
            let mut enc = s.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("wj_gpu compute") });
            {
                let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes: None });
                cp.set_pipeline(&pipeline);
                for (g, bg) in &groups {
                    cp.set_bind_group(*g, bg, &[]);
                }
                for d in &pass.dispatches {
                    cp.dispatch_workgroups(d[0], d[1], d[2]);
                }
            }
            s.queue.submit([enc.finish()]);
        })?;
        self.wait("submit")
    }
    fn release(&mut self, kind: ResourceKind, id: u64) {
        match kind {
            ResourceKind::Buffer => {
                if let Some(b) = self.buffers.remove(&id) {
                    b.buffer.destroy();
                }
            }
            ResourceKind::Shader => {
                self.shaders.remove(&id);
            }
            ResourceKind::ComputePipeline => {
                self.pipelines.remove(&id);
            }
            ResourceKind::Texture | ResourceKind::RenderPipeline => {}
        }
    }
    fn release_all(&mut self) {
        for (_, b) in self.buffers.drain() {
            b.buffer.destroy();
        }
        self.shaders.clear();
        self.pipelines.clear();
    }
    fn live_resources(&self) -> u64 {
        (self.buffers.len() + self.shaders.len() + self.pipelines.len()) as u64
    }
    fn set_wait_limit(&mut self, limit: Option<Duration>) {
        self.wait_limit = limit;
    }
    fn take_fault(&mut self) -> Option<Fault> {
        self.fault.take()
    }
}

#[cfg(test)]
mod instance_tests {
    #[test]
    fn the_noncompliant_adapter_flag_is_set_only_under_its_test_feature() {
        let on = super::instance_descriptor().flags.contains(wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER);
        assert_eq!(on, cfg!(feature = "noncompliant-adapter-for-tests"));
    }
}
