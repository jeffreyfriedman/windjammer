//! The public device: validated, handle-based, backend-agnostic.
//!
//! Handle lifetime (the resident-handle gate): a `Handle` is an index plus a generation. `release`
//! frees the backend resource and bumps the generation, so a stale copy of the handle is an `Err`,
//! never another resource's data. Dropping the `Device` releases everything.

use crate::adapter::check_adapter;
use crate::backend::*;
use crate::formats::*;
use crate::readback::strip_row_padding;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle {
    index: u32,
    generation: u32,
}

struct Slot {
    generation: u32,
    live: Option<(ResourceKind, u64)>,
    /// Texture facts the device needs after creation (size is checked here, not in the backend).
    tex: Option<TextureDesc>,
    buf_size: u64,
}

pub struct Device {
    backend: Box<dyn Backend>,
    slots: Vec<Slot>,
    free: Vec<u32>,
}

/// One render pass in plain terms. `colors` is (texture, clear rgba); `depth` is (texture, clear).
pub struct RenderPassSpec<'a> {
    pub pipeline: Handle,
    pub binds: &'a [(u32, u32, Handle)],
    pub colors: &'a [(Handle, [f64; 4])],
    pub depth: Option<(Handle, f32)>,
    /// (vertex buffer, index buffer, index count, instances)
    pub draws: &'a [(Handle, Handle, u32, u32)],
}

impl Device {
    /// Open a device on a backend. A software adapter is refused here (gate G2).
    pub fn new(backend: Box<dyn Backend>) -> Result<Device, String> {
        check_adapter(&backend.info())?;
        Ok(Device { backend, slots: Vec::new(), free: Vec::new() })
    }

    /// Test-only (feature `software-adapter-for-tests`): open a device on any adapter, software included.
    #[cfg(feature = "software-adapter-for-tests")]
    pub fn new_allowing_software(backend: Box<dyn Backend>) -> Result<Device, String> {
        Ok(Device { backend, slots: Vec::new(), free: Vec::new() })
    }

    /// A device on the fake backend (tests, interpreted programs without a GPU). Named, never implicit.
    pub fn new_fake() -> Result<Device, String> {
        Device::new(Box::new(crate::fake::FakeBackend::hardware()))
    }

    pub fn adapter_name(&self) -> String {
        self.backend.info().name
    }

    pub fn adapter_info(&self) -> AdapterInfo {
        self.backend.info()
    }

    pub fn compute_limits(&self) -> crate::backend::ComputeLimits {
        self.backend.compute_limits()
    }

    /// Bound every later wait on the GPU (see `Backend::set_wait_limit`).
    pub fn set_wait_limit(&mut self, limit: Option<std::time::Duration>) {
        self.backend.set_wait_limit(limit)
    }

    /// The device-level fault behind the last `Err` (lost, timed out, out of memory), if it was one.
    pub fn take_fault(&mut self) -> Option<Fault> {
        self.backend.take_fault()
    }

    /// Number of live resources the backend holds (for the lifetime gate).
    pub fn live_resources(&self) -> u64 {
        self.backend.live_resources()
    }

    fn alloc(&mut self, kind: ResourceKind, id: u64, tex: Option<TextureDesc>, buf_size: u64) -> Handle {
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.live = Some((kind, id));
            slot.tex = tex;
            slot.buf_size = buf_size;
            Handle { index, generation: slot.generation }
        } else {
            self.slots.push(Slot { generation: 0, live: Some((kind, id)), tex, buf_size });
            Handle { index: (self.slots.len() - 1) as u32, generation: 0 }
        }
    }

    fn resolve(&self, h: Handle, want: ResourceKind) -> Result<u64, String> {
        let slot = self.slots.get(h.index as usize).ok_or("handle does not belong to this device")?;
        if slot.generation != h.generation {
            return Err("stale handle: the resource was released".to_string());
        }
        match slot.live {
            Some((kind, id)) if kind == want => Ok(id),
            Some((kind, _)) => Err(format!("handle is a {:?}, expected a {:?}", kind, want)),
            None => Err("stale handle: the resource was released".to_string()),
        }
    }

    /// Free a resource. Releasing twice is an `Err`, not a crash.
    pub fn release(&mut self, h: Handle) -> Result<(), String> {
        let slot = self.slots.get_mut(h.index as usize).ok_or("handle does not belong to this device")?;
        if slot.generation != h.generation || slot.live.is_none() {
            return Err("handle already released".to_string());
        }
        let (kind, id) = slot.live.take().unwrap();
        slot.generation += 1;
        slot.tex = None;
        self.free.push(h.index);
        self.backend.release(kind, id);
        Ok(())
    }

    pub fn create_buffer(&mut self, kind: &str, size: u64) -> Result<Handle, String> {
        let kind = match kind {
            "storage" => BufferKind::Storage,
            "uniform" => BufferKind::Uniform,
            "index" => BufferKind::Index,
            "vertex" => BufferKind::Vertex,
            other => return Err(format!("unknown buffer kind `{}`; accepted: storage, uniform, index, vertex", other)),
        };
        let id = self.backend.create_buffer(kind, size)?;
        Ok(self.alloc(ResourceKind::Buffer, id, None, size))
    }

    pub fn write_buffer(&mut self, h: Handle, offset: u64, data: &[u8]) -> Result<(), String> {
        let id = self.resolve(h, ResourceKind::Buffer)?;
        self.backend.write_buffer(id, offset, data)
    }

    pub fn read_buffer(&mut self, h: Handle, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        let id = self.resolve(h, ResourceKind::Buffer)?;
        self.backend.read_buffer(id, offset, len)
    }

    pub fn create_texture(&mut self, width: u32, height: u32, mips: u32, format: &str, render_target: bool) -> Result<Handle, String> {
        let format = Format::parse(format)?;
        let desc = TextureDesc { width, height, mips, format, render_target };
        let id = self.backend.create_texture(&desc)?;
        Ok(self.alloc(ResourceKind::Texture, id, Some(desc), 0))
    }

    fn texture_desc(&self, h: Handle) -> Result<TextureDesc, String> {
        self.resolve(h, ResourceKind::Texture)?;
        Ok(self.slots[h.index as usize].tex.clone().unwrap())
    }

    pub fn write_texture(&mut self, h: Handle, mip: u32, data: &[u8]) -> Result<(), String> {
        let id = self.resolve(h, ResourceKind::Texture)?;
        self.backend.write_texture(id, mip, data)
    }

    /// Tight rows (no GPU row padding) of one mip level (gate G4).
    pub fn read_texture(&mut self, h: Handle, mip: u32) -> Result<Vec<u8>, String> {
        let desc = self.texture_desc(h)?;
        let id = self.resolve(h, ResourceKind::Texture)?;
        let img = self.backend.read_texture_padded(id, mip)?;
        strip_row_padding(&img, desc.format.bytes_per_texel())
    }

    pub fn create_shader(&mut self, wgsl: &str) -> Result<Handle, String> {
        let id = self.backend.create_shader(wgsl)?;
        Ok(self.alloc(ResourceKind::Shader, id, None, 0))
    }

    pub fn create_compute_pipeline(&mut self, shader: Handle, entry: &str) -> Result<Handle, String> {
        let sid = self.resolve(shader, ResourceKind::Shader)?;
        let id = self.backend.create_compute_pipeline(sid, entry)?;
        Ok(self.alloc(ResourceKind::ComputePipeline, id, None, 0))
    }

    /// `vertex_layout` like "float32x3,float32x2"; `color_formats` like "rgba8unorm,r32uint".
    #[allow(clippy::too_many_arguments)]
    pub fn create_render_pipeline(
        &mut self,
        shader: Handle,
        vs: &str,
        fs: &str,
        vertex_layout: &str,
        color_formats: &str,
        depth_format: &str,
        topology: &str,
        cull: &str,
    ) -> Result<Handle, String> {
        let sid = self.resolve(shader, ResourceKind::Shader)?;
        let mut colors = Vec::new();
        for part in color_formats.split(',') {
            if part.trim().is_empty() {
                continue;
            }
            colors.push(Format::parse(part.trim())?);
        }
        let depth = if depth_format.is_empty() {
            None
        } else {
            let f = Format::parse(depth_format)?;
            if !f.is_depth() {
                return Err(format!("`{}` is not a depth format", depth_format));
            }
            Some(f)
        };
        let desc = RenderPipelineDesc {
            shader: sid,
            vs: vs.to_string(),
            fs: fs.to_string(),
            vertex_layout: parse_vertex_layout(vertex_layout)?,
            colors,
            depth,
            topology: Topology::parse(topology)?,
            cull: Cull::parse(cull)?,
        };
        let id = self.backend.create_render_pipeline(&desc)?;
        Ok(self.alloc(ResourceKind::RenderPipeline, id, None, 0))
    }

    fn resolve_binds(&self, binds: &[(u32, u32, Handle)]) -> Result<Vec<BindEntry>, String> {
        let mut out = Vec::new();
        for (group, binding, h) in binds {
            let slot = self.slots.get(h.index as usize).ok_or("bind handle does not belong to this device")?;
            let target = match slot.live {
                Some((ResourceKind::Buffer, id)) if slot.generation == h.generation => BindTarget::Buffer(id),
                Some((ResourceKind::Texture, id)) if slot.generation == h.generation => BindTarget::Texture(id),
                _ => return Err(format!("binding ({},{}) names a released or non-bindable handle", group, binding)),
            };
            out.push(BindEntry { group: *group, binding: *binding, target });
        }
        Ok(out)
    }

    /// Run a compute pass and wait for it. Each dispatch is [x, y, z] workgroups.
    pub fn dispatch(&mut self, pipeline: Handle, binds: &[(u32, u32, Handle)], groups: [u32; 3]) -> Result<(), String> {
        let pid = self.resolve(pipeline, ResourceKind::ComputePipeline)?;
        if groups.iter().any(|g| *g == 0) {
            return Err("dispatch workgroup counts must be greater than zero".to_string());
        }
        let pass = PassDesc {
            kind: PassKind::Compute { pipeline: pid },
            binds: self.resolve_binds(binds)?,
            colors: Vec::new(),
            depth: None,
            draws: Vec::new(),
            dispatches: vec![groups],
        };
        self.backend.submit(&pass)
    }

    /// Run a render pass and wait for it.
    pub fn render(&mut self, spec: &RenderPassSpec) -> Result<(), String> {
        let pid = self.resolve(spec.pipeline, ResourceKind::RenderPipeline)?;
        let mut colors = Vec::new();
        for (h, clear) in spec.colors {
            let desc = self.texture_desc(*h)?;
            if !desc.render_target {
                return Err("colour target texture was not created as a render target".to_string());
            }
            colors.push(ColorTarget { texture: self.resolve(*h, ResourceKind::Texture)?, clear: clear.to_vec() });
        }
        let depth = match spec.depth {
            Some((h, v)) => {
                let desc = self.texture_desc(h)?;
                if !desc.format.is_depth() {
                    return Err("depth target texture does not have a depth format".to_string());
                }
                Some((self.resolve(h, ResourceKind::Texture)?, v))
            }
            None => None,
        };
        let mut draws = Vec::new();
        for (vb, ib, n, inst) in spec.draws {
            draws.push(Draw {
                vertex_buffer: self.resolve(*vb, ResourceKind::Buffer)?,
                index_buffer: self.resolve(*ib, ResourceKind::Buffer)?,
                index_count: *n,
                instances: *inst,
            });
        }
        let pass = PassDesc {
            kind: PassKind::Render { pipeline: pid },
            binds: self.resolve_binds(spec.binds)?,
            colors,
            depth,
            draws,
            dispatches: Vec::new(),
        };
        self.backend.submit(&pass)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.backend.release_all();
    }
}
