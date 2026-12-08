//! The backend seam. Everything above this trait is shared by the fake and the real backend, so the
//! gates that run on the fake (adapter policy, readback padding, handle lifetime, validation) cover
//! the real path too. The trait holds plain data only: no GPU library type crosses it (gate G6).

use crate::formats::{Address, Cull, Filter, Format, Topology, VertexFormat};

/// Row alignment of a texture-to-buffer copy (the WebGPU rule).
pub const COPY_BYTES_PER_ROW_ALIGNMENT: u32 = 256;

pub fn padded_bytes_per_row(width: u32, bytes_per_texel: u32) -> u32 {
    let tight = width * bytes_per_texel;
    ((tight + COPY_BYTES_PER_ROW_ALIGNMENT - 1) / COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT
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

#[derive(Clone, Debug)]
pub struct AdapterInfo {
    pub name: String,
    /// "metal" | "vulkan" | "dx12" | "fake"
    pub backend: String,
    /// driver and driver_info joined
    pub driver: String,
    pub kind: DeviceKind,
    /// Native 64-bit float in shaders (with the 64-bit integers its bit casts need). Never emulated.
    pub native_f64: bool,
}

/// The limits of an adapter that decide whether a compute kernel can be bound (a kernel past them takes the CPU).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComputeLimits {
    pub max_storage_buffers_per_shader_stage: u32,
    pub max_uniform_buffer_binding_size: u64,
}

impl Default for ComputeLimits {
    /// The WebGPU baseline every conforming adapter meets.
    fn default() -> Self {
        ComputeLimits { max_storage_buffers_per_shader_stage: 8, max_uniform_buffer_binding_size: 65536 }
    }
}

/// A device-level failure seen by a backend: the device is gone, a wait on the GPU passed its limit, or the GPU ran
/// out of memory. `Device::take_fault` reports it after an `Err`, so a caller can tell these from a bad request.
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
    /// The adapter's binding limits (the WebGPU baseline unless a backend knows better).
    fn compute_limits(&self) -> ComputeLimits {
        ComputeLimits::default()
    }
    /// True where the backend really compiles shaders without fast math.
    fn supports_precise_math(&self) -> bool;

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

    /// Bound every later wait on the GPU (`None`: wait as long as it takes). A wait past the bound is an `Err`
    /// and `take_fault` gives `Fault::Timeout`.
    fn set_wait_limit(&mut self, _limit: Option<std::time::Duration>) {}
    /// The device-level fault behind the last `Err`, if it was one (and forget it).
    fn take_fault(&mut self) -> Option<Fault> {
        None
    }
}
