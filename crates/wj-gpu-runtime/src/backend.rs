//! The backend seam. Everything above this trait is shared by the fake and the real backend, so the
//! gates that run on the fake (adapter policy, readback padding, handle lifetime, validation) cover
//! the real path too. The trait holds plain data only: no GPU library type crosses it (gate G6).

use crate::formats::{Address, Cull, Filter, Format, Topology, VertexFormat};

/// Row alignment of a texture-to-buffer copy (the WebGPU rule).
pub const COPY_BYTES_PER_ROW_ALIGNMENT: u32 = 256;

/// Row stride of a texture-to-buffer copy. An `Err` (never a wrap or a panic) when the row is too wide for `u32`.
pub fn padded_bytes_per_row(width: u32, bytes_per_texel: u32) -> Result<u32, String> {
    let tight = width
        .checked_mul(bytes_per_texel)
        .ok_or_else(|| format!("a row of {} texels of {} bytes overflows u32", width, bytes_per_texel))?;
    tight
        .checked_next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT)
        .ok_or_else(|| format!("a {} byte row cannot be padded to {} bytes without overflowing u32", tight, COPY_BYTES_PER_ROW_ALIGNMENT))
}

/// What a backend can hold and run. `Device` checks every caller-supplied size against these before a
/// backend sees it, so a backend never has to defend against an absurd size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest buffer, and the largest total size of one texture (all mips), in bytes.
    pub max_buffer_size: u64,
    /// Largest texture width or height.
    pub max_texture_dimension: u32,
    /// Largest workgroup count of one dispatch, per axis.
    pub max_workgroups_per_dimension: u32,
}

impl Limits {
    /// The WebGPU default limits: what any conforming adapter must offer.
    pub const WEBGPU_DEFAULT: Limits =
        Limits { max_buffer_size: 256 * 1024 * 1024, max_texture_dimension: 8192, max_workgroups_per_dimension: 65535 };
}

/// What the adapter offers beyond `Limits`, reported through the adapter API so callers can gate on it.
/// `shader_f16` is REQUIRED by downstream compute projects: a caller that needs it uses `Device::require_shader_f16`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdapterCaps {
    /// Half-precision floats in shaders (`enable f16;`).
    pub shader_f16: bool,
    /// Native 64-bit floats in shaders.
    pub shader_f64: bool,
    /// Native 64-bit integers in shaders (a shader that bit-casts 64-bit floats needs both).
    pub shader_int64: bool,
    /// GPU timestamp queries.
    pub timestamp_query: bool,
    pub max_uniform_buffer_binding_size: u64,
    pub max_storage_buffer_binding_size: u64,
    pub max_compute_invocations_per_workgroup: u32,
    pub max_compute_workgroup_size: [u32; 3],
    pub max_bind_groups: u32,
    pub max_storage_buffers_per_shader_stage: u32,
}

impl AdapterCaps {
    /// The WebGPU default limits and no optional features: what any conforming adapter must offer.
    pub const BASELINE: AdapterCaps = AdapterCaps {
        shader_f16: false,
        shader_f64: false,
        shader_int64: false,
        timestamp_query: false,
        max_uniform_buffer_binding_size: 64 * 1024,
        max_storage_buffer_binding_size: 128 * 1024 * 1024,
        max_compute_invocations_per_workgroup: 256,
        max_compute_workgroup_size: [256, 256, 64],
        max_bind_groups: 4,
        max_storage_buffers_per_shader_stage: 8,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Discrete,
    Integrated,
    Virtual,
    Cpu,
    Other,
}

impl DeviceKind {
    pub fn name(self) -> &'static str {
        match self {
            DeviceKind::Discrete => "discrete",
            DeviceKind::Integrated => "integrated",
            DeviceKind::Virtual => "virtual",
            DeviceKind::Cpu => "cpu",
            DeviceKind::Other => "other",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    pub name: String,
    /// "metal" | "vulkan" | "dx12" | "fake"
    pub backend: String,
    /// driver and driver_info joined
    pub driver: String,
    pub kind: DeviceKind,
}

/// A device-level failure: the device is gone, a wait on the GPU passed its limit, or the GPU ran out of memory.
/// `Device::take_fault` reports it after an `Err`, so a caller can tell these from a bad request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Lost,
    Timeout,
    OutOfMemory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    Storage,
    Uniform,
    Index,
    Vertex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    Buffer,
    Texture,
    Shader,
    ComputePipeline,
    RenderPipeline,
}

#[derive(Clone, Debug)]
pub struct TextureDesc {
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub format: Format,
    pub render_target: bool,
}

/// Size of one mip level, at least 1x1. `mip` past 31 reads as 1x1 rather than overflowing the shift.
pub fn mip_size(desc: &TextureDesc, mip: u32) -> (u32, u32) {
    let level = |v: u32| v.checked_shr(mip).unwrap_or(0).max(1);
    (level(desc.width), level(desc.height))
}

/// Bytes of one mip level, checked: a texture the size of `u32::MAX` squared is an `Err`, not a wrapped length.
pub fn mip_bytes(desc: &TextureDesc, mip: u32) -> Result<u64, String> {
    let (w, h) = mip_size(desc, mip);
    (w as u64)
        .checked_mul(h as u64)
        .and_then(|texels| texels.checked_mul(desc.format.bytes_per_texel() as u64))
        .ok_or_else(|| format!("mip {} of a {}x{} texture overflows u64 bytes", mip, desc.width, desc.height))
}

/// Bytes of the whole mip chain, checked.
pub fn texture_total_bytes(desc: &TextureDesc) -> Result<u64, String> {
    let mut total: u64 = 0;
    for m in 0..desc.mips {
        total = total
            .checked_add(mip_bytes(desc, m)?)
            .ok_or_else(|| format!("a {}x{} texture with {} mips overflows u64 bytes", desc.width, desc.height, desc.mips))?;
    }
    Ok(total)
}

#[derive(Clone, Debug)]
pub struct RenderPipelineDesc {
    pub shader: u64,
    pub vs: String,
    pub fs: String,
    pub vertex_layout: Vec<VertexFormat>,
    pub colors: Vec<Format>,
    pub depth: Option<Format>,
    pub topology: Topology,
    pub cull: Cull,
}

#[derive(Clone, Debug)]
pub enum BindTarget {
    Buffer(u64),
    Texture(u64),
    Sampler { filter: Filter, address: Address },
}

#[derive(Clone, Debug)]
pub struct BindEntry {
    pub group: u32,
    pub binding: u32,
    pub target: BindTarget,
}

#[derive(Clone, Debug)]
pub struct ColorTarget {
    pub texture: u64,
    pub clear: Vec<f64>,
}

#[derive(Clone, Debug)]
pub struct Draw {
    pub vertex_buffer: u64,
    pub index_buffer: u64,
    pub index_count: u32,
    pub instances: u32,
}

#[derive(Clone, Debug)]
pub enum PassKind {
    Render { pipeline: u64 },
    Compute { pipeline: u64 },
}

/// A whole pass, stateless: everything travels with it (as in the engine's `DispatchDesc`).
#[derive(Clone, Debug)]
pub struct PassDesc {
    pub kind: PassKind,
    pub binds: Vec<BindEntry>,
    pub colors: Vec<ColorTarget>,
    pub depth: Option<(u64, f32)>,
    pub draws: Vec<Draw>,
    pub dispatches: Vec<[u32; 3]>,
}

/// A texture copied out the way the GPU does it: rows padded to `COPY_BYTES_PER_ROW_ALIGNMENT`.
#[derive(Clone, Debug)]
pub struct PaddedImage {
    pub data: Vec<u8>,
    pub bytes_per_row: u32,
    pub width: u32,
    pub height: u32,
}

pub trait Backend: Send {
    fn info(&self) -> AdapterInfo;
    /// True where the backend really compiles shaders without fast math.
    fn supports_precise_math(&self) -> bool;
    /// True where shaders can use native 64-bit floats (wgpu: the adapter's `SHADER_F64` feature).
    fn supports_native_f64(&self) -> bool;
    /// The limits `Device` enforces on every size a caller supplies.
    fn limits(&self) -> Limits;
    /// Optional features and extra limits of the adapter. Defaults to the WebGPU baseline.
    fn caps(&self) -> AdapterCaps {
        AdapterCaps::BASELINE
    }

    fn create_buffer(&mut self, kind: BufferKind, size: u64) -> Result<u64, String>;
    fn write_buffer(&mut self, id: u64, offset: u64, data: &[u8]) -> Result<(), String>;
    fn read_buffer(&mut self, id: u64, offset: u64, len: u64) -> Result<Vec<u8>, String>;

    fn create_texture(&mut self, desc: &TextureDesc) -> Result<u64, String>;
    /// `data` is tight rows of exactly the mip's size.
    fn write_texture(&mut self, id: u64, mip: u32, data: &[u8]) -> Result<(), String>;
    fn read_texture_padded(&mut self, id: u64, mip: u32) -> Result<PaddedImage, String>;

    fn create_shader(&mut self, wgsl: &str) -> Result<u64, String>;
    fn create_compute_pipeline(&mut self, shader: u64, entry: &str) -> Result<u64, String>;
    fn create_render_pipeline(&mut self, desc: &RenderPipelineDesc) -> Result<u64, String>;

    /// Runs the pass and waits for it to finish.
    fn submit(&mut self, pass: &PassDesc) -> Result<(), String>;

    fn release(&mut self, kind: ResourceKind, id: u64);
    fn release_all(&mut self);
    fn live_resources(&self) -> u64;

    /// Bound every later wait on the GPU (`None`, the default: wait as long as it takes). A wait past the bound is an
    /// `Err`, and `take_fault` gives `Fault::Timeout`.
    fn set_wait_limit(&mut self, _limit: Option<std::time::Duration>) {}
    /// The device-level fault behind the last `Err`, if it was one (and forget it).
    fn take_fault(&mut self) -> Option<Fault> {
        None
    }
}
