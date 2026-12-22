//! The fake backend: CPU memory, no GPU. It emulates what the gates need to see: the 256-byte padded
//! row readback, handle bookkeeping, validation. Compute passes run built-in programs chosen by entry
//! point name (it cannot execute WGSL): `iota_u32` and `double_u32`, both over binding (0,0).
//! Render passes apply their clear values to the color and depth targets.

//! The fake backend: CPU memory, no GPU, test-only (it is not on the Windjammer surface). It emulates what
//! the fake-level gates need to see: the 256-byte padded row readback, handle bookkeeping, validation.
//!
//! It cannot execute WGSL. A shader is runnable only if its exact source was registered up front with
//! `FakeBackend::with_shader`, together with a typed `FakeEntry` for each entry point; the program a compute
//! pipeline runs is that registered `FakeProgram`, fixed when the pipeline is created. Nothing is chosen
//! by an entry-point name or a substring, and an unregistered source (a user's shader) is an `Err`, never
//! silently replaced by a built-in. Render passes apply their clear values to the color and depth targets.

use crate::backend::*;
use crate::formats::Format;
use std::collections::HashMap;

/// A built-in compute program the fake can run, both over the buffer at binding (0,0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FakeProgram {
    /// word i = i
    IotaU32,
    /// word i = word i * 2 (wrapping)
    DoubleU32,
}

/// What a registered entry point is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FakeEntry {
    Compute(FakeProgram),
    Vertex,
    Fragment,
}

struct FakeTexture {
    desc: TextureDesc,
    mips: Vec<Vec<u8>>,
}

pub struct FakeBackend {
    info: AdapterInfo,
    limits: Limits,
    native_f64: bool,
    caps: AdapterCaps,
    next: u64,
    /// Registered sources: exact source text and its typed entry points.
    registry: Vec<(String, Vec<(String, FakeEntry)>)>,
    buffers: HashMap<u64, Vec<u8>>,
    textures: HashMap<u64, FakeTexture>,
    shaders: HashMap<u64, Vec<(String, FakeEntry)>>,
    compute: HashMap<u64, FakeProgram>,
    render: HashMap<u64, RenderPipelineDesc>,
}

impl FakeBackend {
    pub fn new(info: AdapterInfo) -> FakeBackend {
        FakeBackend {
            info,
            limits: Limits::WEBGPU_DEFAULT,
            native_f64: false,
            caps: AdapterCaps::BASELINE,
            next: 1,
            registry: Vec::new(),
            buffers: HashMap::new(),
            textures: HashMap::new(),
            shaders: HashMap::new(),
            compute: HashMap::new(),
            render: HashMap::new(),
        }
    }

    /// A fake that looks like a discrete hardware GPU.
    pub fn hardware() -> FakeBackend {
        FakeBackend::new(AdapterInfo {
            name: "Fake Discrete GPU".to_string(),
            backend: "fake".to_string(),
            driver: "wj-gpu fake".to_string(),
            kind: DeviceKind::Discrete,
        })
    }

    /// Register a shader source this fake may run: the exact `wgsl` text and the typed meaning of each entry point.
    pub fn with_shader(mut self, wgsl: &str, entries: &[(&str, FakeEntry)]) -> FakeBackend {
        self.registry.push((wgsl.to_string(), entries.iter().map(|(n, e)| (n.to_string(), *e)).collect()));
        self
    }

    pub fn with_limits(mut self, limits: Limits) -> FakeBackend {
        self.limits = limits;
        self
    }

    pub fn with_native_f64(mut self, native_f64: bool) -> FakeBackend {
        self.native_f64 = native_f64;
        self
    }

    pub fn with_caps(mut self, caps: AdapterCaps) -> FakeBackend {
        self.caps = caps;
        self
    }

    fn fresh(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    fn entry_of(&self, shader: u64, entry: &str) -> Result<FakeEntry, String> {
        let entries = self.shaders.get(&shader).ok_or("shader is not live")?;
        entries.iter().find(|(name, _)| name == entry).map(|(_, e)| *e).ok_or_else(|| {
            let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
            format!("entry point `{}` is not registered for this shader; registered: {}", entry, names.join(", "))
        })
    }
}

fn usize_of(v: u64, what: &str) -> Result<usize, String> {
    usize::try_from(v).map_err(|_| format!("{} of {} does not fit this platform's address space", what, v))
}

/// `offset + len` against a buffer of `size` bytes, without overflowing.
fn range(offset: u64, len: u64, size: usize, verb: &str) -> Result<(usize, usize), String> {
    let end = offset.checked_add(len).ok_or_else(|| format!("{} of {} bytes at offset {} overflows u64", verb, len, offset))?;
    if end > size as u64 {
        return Err(format!("{} of {} bytes at offset {} overruns a {} byte buffer", verb, len, offset, size));
    }
    Ok((offset as usize, end as usize))
}

fn encode_clear(format: Format, clear: &[f64]) -> Vec<u8> {
    let c = |i: usize| clear.get(i).copied().unwrap_or(0.0);
    let mut out = Vec::new();
    match format {
        Format::Rgba8Unorm | Format::Rgba8UnormSrgb => {
            for i in 0..4 {
                let v = if i == 3 && clear.len() < 4 { 1.0 } else { c(i) };
                out.push((v.clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        Format::Rgba32Float => {
            for i in 0..4 {
                let v = if i == 3 && clear.len() < 4 { 1.0 } else { c(i) };
                out.extend_from_slice(&(v as f32).to_le_bytes());
            }
        }
        Format::R32Float | Format::Depth32Float => out.extend_from_slice(&(c(0) as f32).to_le_bytes()),
        Format::R32Uint => out.extend_from_slice(&(c(0) as u32).to_le_bytes()),
    }
    out
}

impl Backend for FakeBackend {
    fn info(&self) -> AdapterInfo {
        self.info.clone()
    }
    fn supports_precise_math(&self) -> bool {
        true
    }
    fn supports_native_f64(&self) -> bool {
        self.native_f64
    }
    fn limits(&self) -> Limits {
        self.limits
    }
    fn caps(&self) -> AdapterCaps {
        self.caps
    }

    fn create_buffer(&mut self, _kind: BufferKind, size: u64) -> Result<u64, String> {
        if size == 0 {
            return Err("buffer size must be greater than zero".to_string());
        }
        if size > self.limits.max_buffer_size {
            return Err(format!("buffer of {} bytes exceeds the {} byte limit", size, self.limits.max_buffer_size));
        }
        let bytes = vec![0u8; usize_of(size, "buffer size")?];
        let id = self.fresh();
        self.buffers.insert(id, bytes);
        Ok(id)
    }

    fn write_buffer(&mut self, id: u64, offset: u64, data: &[u8]) -> Result<(), String> {
        let buf = self.buffers.get_mut(&id).ok_or("buffer is not live")?;
        let (start, end) = range(offset, data.len() as u64, buf.len(), "write")?;
        buf[start..end].copy_from_slice(data);
        Ok(())
    }

    fn read_buffer(&mut self, id: u64, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        let buf = self.buffers.get(&id).ok_or("buffer is not live")?;
        let (start, end) = range(offset, len, buf.len(), "read")?;
        Ok(buf[start..end].to_vec())
    }

    fn create_texture(&mut self, desc: &TextureDesc) -> Result<u64, String> {
        if desc.width == 0 || desc.height == 0 {
            return Err("texture width and height must be greater than zero".to_string());
        }
        if desc.mips == 0 {
            return Err("texture needs at least one mip level".to_string());
        }
        if desc.width > self.limits.max_texture_dimension || desc.height > self.limits.max_texture_dimension {
            return Err(format!(
                "texture {}x{} exceeds the {} texel dimension limit",
                desc.width, desc.height, self.limits.max_texture_dimension
            ));
        }
        let total = texture_total_bytes(desc)?;
        if total > self.limits.max_buffer_size {
            return Err(format!("texture of {} bytes exceeds the {} byte limit", total, self.limits.max_buffer_size));
        }
        let mut mips = Vec::new();
        for m in 0..desc.mips {
            mips.push(vec![0u8; usize_of(mip_bytes(desc, m)?, "mip size")?]);
        }
        let id = self.fresh();
        self.textures.insert(id, FakeTexture { desc: desc.clone(), mips });
        Ok(id)
    }

    fn write_texture(&mut self, id: u64, mip: u32, data: &[u8]) -> Result<(), String> {
        let tex = self.textures.get_mut(&id).ok_or("texture is not live")?;
        if mip >= tex.desc.mips {
            return Err(format!("mip {} is out of range (texture has {})", mip, tex.desc.mips));
        }
        let want = tex.mips[mip as usize].len();
        if data.len() != want {
            return Err(format!("texture write of {} bytes does not match the {} bytes of mip {}", data.len(), want, mip));
        }
        tex.mips[mip as usize].copy_from_slice(data);
        Ok(())
    }

    fn read_texture_padded(&mut self, id: u64, mip: u32) -> Result<PaddedImage, String> {
        let tex = self.textures.get(&id).ok_or("texture is not live")?;
        if mip >= tex.desc.mips {
            return Err(format!("mip {} is out of range (texture has {})", mip, tex.desc.mips));
        }
        let (w, h) = mip_size(&tex.desc, mip);
        let bpt = tex.desc.format.bytes_per_texel();
        let tight = (w as u64 * bpt as u64) as usize; // w * bpt fits u64 (both u32); padded_bytes_per_row checks u32
        let stride_u32 = padded_bytes_per_row(w, bpt)?;
        let stride = stride_u32 as usize;
        let total = stride
            .checked_mul(h as usize)
            .ok_or_else(|| format!("{} rows of {} bytes overflow the address space", h, stride))?;
        let src = &tex.mips[mip as usize];
        // Padding bytes are poison, not zero, so a reader that forgets to strip them fails loudly.
        let mut data = vec![0xEEu8; total];
        for row in 0..h as usize {
            data[row * stride..row * stride + tight].copy_from_slice(&src[row * tight..(row + 1) * tight]);
        }
        Ok(PaddedImage { data, bytes_per_row: stride_u32, width: w, height: h })
    }

    fn create_shader(&mut self, wgsl: &str) -> Result<u64, String> {
        if wgsl.trim().is_empty() {
            return Err("shader source is empty".to_string());
        }
        let entries = match self.registry.iter().find(|(src, _)| src == wgsl) {
            Some((_, entries)) => entries.clone(),
            None => {
                return Err("the fake backend cannot execute WGSL: this source is not a registered built-in \
                            (FakeBackend::with_shader), and a built-in is never substituted for user code"
                    .to_string())
            }
        };
        let id = self.fresh();
        self.shaders.insert(id, entries);
        Ok(id)
    }

    fn create_compute_pipeline(&mut self, shader: u64, entry: &str) -> Result<u64, String> {
        let program = match self.entry_of(shader, entry)? {
            FakeEntry::Compute(p) => p,
            other => return Err(format!("entry point `{}` is a {:?} entry, not a compute entry", entry, other)),
        };
        let id = self.fresh();
        self.compute.insert(id, program);
        Ok(id)
    }

    fn create_render_pipeline(&mut self, desc: &RenderPipelineDesc) -> Result<u64, String> {
        if self.entry_of(desc.shader, &desc.vs)? != FakeEntry::Vertex {
            return Err(format!("entry point `{}` is not a vertex entry", desc.vs));
        }
        if self.entry_of(desc.shader, &desc.fs)? != FakeEntry::Fragment {
            return Err(format!("entry point `{}` is not a fragment entry", desc.fs));
        }
        let id = self.fresh();
        self.render.insert(id, desc.clone());
        Ok(id)
    }

    fn submit(&mut self, pass: &PassDesc) -> Result<(), String> {
        for b in &pass.binds {
            match &b.target {
                BindTarget::Buffer(id) if !self.buffers.contains_key(id) => {
                    return Err(format!("binding ({},{}) names a buffer that is not live", b.group, b.binding))
                }
                BindTarget::Texture(id) if !self.textures.contains_key(id) => {
                    return Err(format!("binding ({},{}) names a texture that is not live", b.group, b.binding))
                }
                _ => {}
            }
        }
        match &pass.kind {
            PassKind::Compute { pipeline } => {
                let program = *self.compute.get(pipeline).ok_or("compute pipeline is not live")?;
                let target = pass
                    .binds
                    .iter()
                    .find(|b| b.group == 0 && b.binding == 0)
                    .and_then(|b| if let BindTarget::Buffer(id) = b.target { Some(id) } else { None })
                    .ok_or("compute pass has no buffer at binding (0,0)")?;
                let mut threads: u64 = 0;
                for d in &pass.dispatches {
                    threads = (d[0] as u64)
                        .checked_mul(d[1] as u64)
                        .and_then(|v| v.checked_mul(d[2] as u64))
                        .and_then(|v| v.checked_mul(64))
                        .and_then(|v| v.checked_add(threads))
                        .ok_or_else(|| format!("dispatch of {:?} workgroups overflows the u64 thread count", d))?;
                }
                let buf = self.buffers.get_mut(&target).ok_or("compute target buffer is not live")?;
                let words = (buf.len() / 4) as u64;
                let n = words.min(threads) as usize;
                match program {
                    FakeProgram::IotaU32 => {
                        for i in 0..n {
                            buf[i * 4..i * 4 + 4].copy_from_slice(&(i as u32).to_le_bytes());
                        }
                    }
                    FakeProgram::DoubleU32 => {
                        for i in 0..n {
                            let at = i * 4;
                            let v = u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]);
                            buf[at..at + 4].copy_from_slice(&v.wrapping_mul(2).to_le_bytes());
                        }
                    }
                }
                Ok(())
            }
            PassKind::Render { pipeline } => {
                if !self.render.contains_key(pipeline) {
                    return Err("render pipeline is not live".to_string());
                }
                for d in &pass.draws {
                    if !self.buffers.contains_key(&d.vertex_buffer) || !self.buffers.contains_key(&d.index_buffer) {
                        return Err("draw names a buffer that is not live".to_string());
                    }
                }
                for c in &pass.colors {
                    let tex = self.textures.get_mut(&c.texture).ok_or("color target is not live")?;
                    let texel = encode_clear(tex.desc.format, &c.clear);
                    let m0 = &mut tex.mips[0];
                    for chunk in m0.chunks_mut(texel.len()) {
                        chunk.copy_from_slice(&texel);
                    }
                }
                if let Some((id, value)) = pass.depth {
                    let tex = self.textures.get_mut(&id).ok_or("depth target is not live")?;
                    let texel = encode_clear(tex.desc.format, &[value as f64]);
                    for chunk in tex.mips[0].chunks_mut(texel.len()) {
                        chunk.copy_from_slice(&texel);
                    }
                }
                Ok(())
            }
        }
    }

    fn release(&mut self, kind: ResourceKind, id: u64) {
        match kind {
            ResourceKind::Buffer => {
                self.buffers.remove(&id);
            }
            ResourceKind::Texture => {
                self.textures.remove(&id);
            }
            ResourceKind::Shader => {
                self.shaders.remove(&id);
            }
            ResourceKind::ComputePipeline => {
                self.compute.remove(&id);
            }
            ResourceKind::RenderPipeline => {
                self.render.remove(&id);
            }
        }
    }

    fn release_all(&mut self) {
        self.buffers.clear();
        self.textures.clear();
        self.shaders.clear();
        self.compute.clear();
        self.render.clear();
    }

    fn live_resources(&self) -> u64 {
        (self.buffers.len() + self.textures.len() + self.shaders.len() + self.compute.len() + self.render.len()) as u64
    }
}
