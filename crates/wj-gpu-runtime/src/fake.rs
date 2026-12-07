//! The fake backend: CPU memory, no GPU. It emulates what the gates need to see: the 256-byte padded
//! row readback, handle bookkeeping, validation. Compute passes run built-in programs chosen by entry
//! point name (it cannot execute WGSL): `iota_u32` and `double_u32`, both over binding (0,0).
//! Render passes apply their clear values to the colour and depth targets.

use crate::backend::*;
use crate::formats::Format;
use std::collections::HashMap;

pub const BUILTIN_PROGRAMS: [&str; 2] = ["iota_u32", "double_u32"];

struct FakeTexture {
    desc: TextureDesc,
    mips: Vec<Vec<u8>>,
}

pub struct FakeBackend {
    info: AdapterInfo,
    next: u64,
    buffers: HashMap<u64, Vec<u8>>,
    textures: HashMap<u64, FakeTexture>,
    shaders: HashMap<u64, String>,
    compute: HashMap<u64, String>,
    render: HashMap<u64, RenderPipelineDesc>,
}

impl FakeBackend {
    pub fn new(info: AdapterInfo) -> FakeBackend {
        FakeBackend {
            info,
            next: 1,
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
            native_f64: false,
        })
    }

    fn fresh(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }
}

pub fn mip_size(desc: &TextureDesc, mip: u32) -> (u32, u32) {
    ((desc.width >> mip).max(1), (desc.height >> mip).max(1))
}

fn encode_clear(format: Format, clear: &[f64]) -> Vec<u8> {
    let c = |i: usize| clear.get(i).copied().unwrap_or(0.0);
    let mut out = Vec::new();
    match format {
        Format::Rgba8Unorm | Format::Rgba8UnormSrgb => {
            for i in 0..4 {
                let v = if i == 3 && clear.len() < 4 { 1.0 } else { c(i) };
                out.push((v.max(0.0).min(1.0) * 255.0).round() as u8);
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

    fn create_buffer(&mut self, _kind: BufferKind, size: u64) -> Result<u64, String> {
        if size == 0 {
            return Err("buffer size must be greater than zero".to_string());
        }
        let id = self.fresh();
        self.buffers.insert(id, vec![0u8; size as usize]);
        Ok(id)
    }

    fn write_buffer(&mut self, id: u64, offset: u64, data: &[u8]) -> Result<(), String> {
        let buf = self.buffers.get_mut(&id).ok_or("buffer is not live")?;
        let end = offset + data.len() as u64;
        if end > buf.len() as u64 {
            return Err(format!("write of {} bytes at offset {} overruns a {} byte buffer", data.len(), offset, buf.len()));
        }
        buf[offset as usize..end as usize].copy_from_slice(data);
        Ok(())
    }

    fn read_buffer(&mut self, id: u64, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        let buf = self.buffers.get(&id).ok_or("buffer is not live")?;
        let end = offset + len;
        if end > buf.len() as u64 {
            return Err(format!("read of {} bytes at offset {} overruns a {} byte buffer", len, offset, buf.len()));
        }
        Ok(buf[offset as usize..end as usize].to_vec())
    }

    fn create_texture(&mut self, desc: &TextureDesc) -> Result<u64, String> {
        if desc.width == 0 || desc.height == 0 {
            return Err("texture width and height must be greater than zero".to_string());
        }
        if desc.mips == 0 {
            return Err("texture needs at least one mip level".to_string());
        }
        let mut mips = Vec::new();
        for m in 0..desc.mips {
            let (w, h) = mip_size(desc, m);
            mips.push(vec![0u8; (w * h * desc.format.bytes_per_texel()) as usize]);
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
        let tight = (w * bpt) as usize;
        let stride = padded_bytes_per_row(w, bpt) as usize;
        let src = &tex.mips[mip as usize];
        // Padding bytes are poison, not zero, so a reader that forgets to strip them fails loudly.
        let mut data = vec![0xEEu8; stride * h as usize];
        for row in 0..h as usize {
            data[row * stride..row * stride + tight].copy_from_slice(&src[row * tight..(row + 1) * tight]);
        }
        Ok(PaddedImage { data, bytes_per_row: stride as u32, width: w, height: h })
    }

    fn create_shader(&mut self, wgsl: &str) -> Result<u64, String> {
        if wgsl.trim().is_empty() {
            return Err("shader source is empty".to_string());
        }
        let id = self.fresh();
        self.shaders.insert(id, wgsl.to_string());
        Ok(id)
    }

    fn create_compute_pipeline(&mut self, shader: u64, entry: &str) -> Result<u64, String> {
        let src = self.shaders.get(&shader).ok_or("shader is not live")?;
        if !src.contains(entry) {
            return Err(format!("entry point `{}` is not in the shader", entry));
        }
        let id = self.fresh();
        self.compute.insert(id, entry.to_string());
        Ok(id)
    }

    fn create_render_pipeline(&mut self, desc: &RenderPipelineDesc) -> Result<u64, String> {
        let src = self.shaders.get(&desc.shader).ok_or("shader is not live")?;
        for entry in [&desc.vs, &desc.fs] {
            if !src.contains(entry.as_str()) {
                return Err(format!("entry point `{}` is not in the shader", entry));
            }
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
                let entry = self.compute.get(pipeline).ok_or("compute pipeline is not live")?.clone();
                let target = pass
                    .binds
                    .iter()
                    .find(|b| b.group == 0 && b.binding == 0)
                    .and_then(|b| if let BindTarget::Buffer(id) = b.target { Some(id) } else { None })
                    .ok_or("compute pass has no buffer at binding (0,0)")?;
                let threads: u64 = pass.dispatches.iter().map(|d| d[0] as u64 * d[1] as u64 * d[2] as u64 * 64).sum();
                let buf = self.buffers.get_mut(&target).unwrap();
                let words = (buf.len() / 4) as u64;
                let n = words.min(threads);
                match entry.as_str() {
                    "iota_u32" => {
                        for i in 0..n {
                            buf[i as usize * 4..i as usize * 4 + 4].copy_from_slice(&(i as u32).to_le_bytes());
                        }
                    }
                    "double_u32" => {
                        for i in 0..n {
                            let at = i as usize * 4;
                            let v = u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]);
                            buf[at..at + 4].copy_from_slice(&v.wrapping_mul(2).to_le_bytes());
                        }
                    }
                    other => {
                        return Err(format!(
                            "fake backend has no built-in program for entry `{}`; built-ins: {}",
                            other,
                            BUILTIN_PROGRAMS.join(", ")
                        ))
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
                    let tex = self.textures.get_mut(&c.texture).ok_or("colour target is not live")?;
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
