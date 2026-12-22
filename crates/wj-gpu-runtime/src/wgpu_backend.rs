//! The real backend (wgpu), wired for every `Backend` operation: buffers, textures, shaders, compute and
//! render pipelines, pass submission and readback.
//!
//! Errors: every operation runs inside wgpu error scopes (validation, out-of-memory, internal), so a bad shader
//! or an invalid pass is an `Err` carrying the driver message, never a panic. The uncaptured-error handler and
//! the device-lost callback record into shared state instead of the default panic; once the device is lost every
//! operation is an `Err` naming the reason. Buffers are allocated in multiples of 4 bytes and unaligned writes
//! and reads are widened to 4-byte boundaries, so any caller range the `Device` accepts works.
//!
//! This is the only file that may name `wgpu::` types, and the module is private: `Device::open` is the
//! only way in. Gate G6 scans every public declaration of every source file for GPU-library names.

use crate::adapter::pick_adapter;
use crate::backend::*;
use crate::formats::{Address, Cull, Filter, Format, Topology, VertexFormat};
use std::collections::{BTreeMap, HashMap};
use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard};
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

fn convert_info(i: &wgpu::AdapterInfo) -> AdapterInfo {
    AdapterInfo {
        name: i.name.clone(),
        backend: format!("{:?}", i.backend).to_lowercase(),
        driver: format!("{} {}", i.driver, i.driver_info).trim().to_string(),
        kind: convert_kind(i.device_type),
    }
}

/// The optional features this backend turns on where the adapter has them; `caps_of` reports each one.
const WANTED_FEATURES: wgpu::Features = wgpu::Features::SHADER_F16
    .union(wgpu::Features::SHADER_F64)
    .union(wgpu::Features::SHADER_INT64)
    .union(wgpu::Features::TIMESTAMP_QUERY);

/// What a device opened on this adapter offers: `open` requests exactly the features reported here.
fn caps_of(adapter: &wgpu::Adapter) -> AdapterCaps {
    let l = adapter.limits();
    let enabled = adapter.features() & WANTED_FEATURES;
    AdapterCaps {
        shader_f16: enabled.contains(wgpu::Features::SHADER_F16),
        shader_f64: enabled.contains(wgpu::Features::SHADER_F64),
        shader_int64: enabled.contains(wgpu::Features::SHADER_INT64),
        timestamp_query: enabled.contains(wgpu::Features::TIMESTAMP_QUERY),
        max_uniform_buffer_binding_size: l.max_uniform_buffer_binding_size,
        max_storage_buffer_binding_size: l.max_storage_buffer_binding_size,
        max_compute_invocations_per_workgroup: l.max_compute_invocations_per_workgroup,
        max_compute_workgroup_size: [
            l.max_compute_workgroup_size_x,
            l.max_compute_workgroup_size_y,
            l.max_compute_workgroup_size_z,
        ],
        max_bind_groups: l.max_bind_groups,
        max_storage_buffers_per_shader_stage: l.max_storage_buffers_per_shader_stage,
    }
}

type Shared<T> = Arc<Mutex<T>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct BufferEntry {
    buffer: wgpu::Buffer,
    /// Allocated size: the caller's size rounded up to `wgpu::COPY_BUFFER_ALIGNMENT`.
    alloc: u64,
}

struct TextureEntry {
    texture: wgpu::Texture,
    desc: TextureDesc,
}

pub struct WgpuBackend {
    info: AdapterInfo,
    limits: Limits,
    caps: AdapterCaps,
    // ManuallyDrop: `Drop for WgpuBackend` destroys these explicitly, under the device-lifecycle lock.
    device: ManuallyDrop<OwnedDevice>,
    queue: ManuallyDrop<wgpu::Queue>,
    _instance: wgpu::Instance, // a clone of the process-wide instance (see `shared_instance`)
    /// Set by the device-lost callback.
    lost: Shared<Option<String>>,
    /// Errors wgpu reported outside any scope (asynchronous failures); drained into the next operation's result.
    stray: Shared<Vec<String>>,
    /// The device-level fault behind the last `Err`, until `take_fault` reads it.
    fault: Shared<Option<Fault>>,
    /// The longest any wait on the GPU may take (`None`: no bound).
    wait_limit: Option<Duration>,
    next: u64,
    buffers: HashMap<u64, BufferEntry>,
    textures: HashMap<u64, TextureEntry>,
    shaders: HashMap<u64, wgpu::ShaderModule>,
    compute: HashMap<u64, wgpu::ComputePipeline>,
    render: HashMap<u64, wgpu::RenderPipeline>,
}

/// The one `wgpu::Instance` of this process, created on first use and cloned (a cheap, `Send + Sync` handle to
/// the same instance in wgpu 29) by every `WgpuBackend::open`. Devices and adapters stay per-open.
///
/// Why process-wide: creating an instance runs `vkCreateInstance`, which loads and negotiates the ICDs. Two
/// threads doing that at once race inside the Vulkan loader: one thread sits in
/// `vk_icdNegotiateLoaderICDInterfaceVersion` (NVIDIA EGL ICD) while another calls
/// `vkEnumerateInstanceExtensionProperties` and jumps through a null pointer in `libvulkan.so.1`. Colab job 42
/// (T4, NVIDIA Vulkan 580.82.07) segfaulted in 7 of 29 parallel conformance runs (0 of 18 serial); gdb showed two
/// test threads in `Instance::new` from `WgpuBackend::open`. `OnceLock` runs the initializer once and blocks the
/// other callers until it is done, so the loader is only ever entered by one thread.
///
/// `WGPU_BACKEND` and the other environment overrides are read when the instance is created, so they are
/// process-wide: the first `open` fixes them for the life of the process.
fn shared_instance() -> wgpu::Instance {
    static INSTANCE: std::sync::OnceLock<wgpu::Instance> = std::sync::OnceLock::new();
    INSTANCE.get_or_init(new_instance).clone()
}

/// The one place an instance is created (counted in debug builds, so a test sees a second one).
fn new_instance() -> wgpu::Instance {
    lifecycle::instance_created();
    wgpu::Instance::new(instance_descriptor())
}

/// wgpu's defaults narrowed by the environment; under the test switch `noncompliant-adapter-for-tests` also the flag
/// that lists non-conformant drivers.
fn instance_descriptor() -> wgpu::InstanceDescriptor {
    #[allow(unused_mut)]
    let mut d = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    #[cfg(feature = "noncompliant-adapter-for-tests")]
    d.flags
        .insert(wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER);
    d
}

/// Process-wide device-lifecycle lock: serializes creating and destroying devices, and nothing else (submission,
/// mapping, polling and resource creation stay concurrent).
///
/// Why: Colab job 43 (T4, NVIDIA Vulkan 580.82.07) deadlocked when several threads dropped a backend at once.
/// `wgpu_hal::vulkan::DeviceShared::drop` calls `vkDestroyDevice`, and one thread held the Vulkan loader lock
/// while the driver joined an exiting thread stuck in libnvidia-eglcore TLS teardown (waiting on a PI mutex); the
/// other droppers, and a concurrent open in `vkEnumeratePhysicalDevices`, blocked on the loader lock.
///
/// Handles given to callers are plain integer ids into this backend's tables (no wgpu object is public or
/// returned), so no user-held handle can outlive the backend and trigger `vkDestroyDevice` elsewhere. Every
/// wgpu resource is owned by the tables, and `Drop for WgpuBackend` empties them first, then drops the queue and
/// the device, all under this lock.
fn lifecycle_lock() -> LifecycleGuard {
    static LIFECYCLE: Mutex<()> = Mutex::new(());
    let guard = lock(&LIFECYCLE);
    lifecycle::entered();
    LifecycleGuard { _guard: guard }
}

/// The lifecycle lock, held. In debug builds this thread is also marked as holding it while the guard lives, so
/// device creation and destruction can check that they run inside it (`lifecycle::check_held`).
struct LifecycleGuard {
    _guard: MutexGuard<'static, ()>,
}

impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        // Runs before `_guard` is dropped, so the mark is cleared while the lock is still held.
        lifecycle::left();
    }
}

/// The backend's `wgpu::Device`. Creating one and dropping it are the two points where the driver's device lifecycle
/// is entered, so both check (debug builds) that this thread holds the lifecycle lock, and both are counted: a device
/// that is created and never destroyed (a missing `ManuallyDrop::drop`) shows as created > destroyed.
struct OwnedDevice(wgpu::Device);

impl OwnedDevice {
    fn new(device: wgpu::Device) -> OwnedDevice {
        lifecycle::check_held();
        lifecycle::device_created();
        OwnedDevice(device)
    }
}

impl Deref for OwnedDevice {
    type Target = wgpu::Device;
    fn deref(&self) -> &wgpu::Device {
        &self.0
    }
}

impl Drop for OwnedDevice {
    fn drop(&mut self) {
        // The wrapped device (and with it the last `vkDestroyDevice` reference this backend holds) is dropped right
        // after this body, still inside the caller's lock.
        lifecycle::check_held();
        lifecycle::device_destroyed();
    }
}

/// Debug-only bookkeeping of the device lifecycle. The NVIDIA races the shared instance and the lifecycle lock fix
/// reproduce only on that driver, so without this nothing fails when either fix is removed. With it, a test on any
/// adapter (lavapipe in CI) sees a second instance, a device created or destroyed outside the lock, or a device that
/// is never destroyed. Release builds compile every function here to nothing. Read through
/// `Device::lifecycle_counters`, which returns plain integers (gate G6).
mod lifecycle {
    #[cfg(debug_assertions)]
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

    #[cfg(debug_assertions)]
    static INSTANCES_CREATED: AtomicU64 = AtomicU64::new(0);
    #[cfg(debug_assertions)]
    static DEVICES_CREATED: AtomicU64 = AtomicU64::new(0);
    #[cfg(debug_assertions)]
    static DEVICES_DESTROYED: AtomicU64 = AtomicU64::new(0);
    #[cfg(debug_assertions)]
    static OUTSIDE_LOCK: AtomicU64 = AtomicU64::new(0);

    #[cfg(debug_assertions)]
    thread_local! {
        static HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[cfg(debug_assertions)]
    fn mark(held: bool) {
        let _ = HELD.try_with(|h| h.set(held));
    }

    pub fn entered() {
        #[cfg(debug_assertions)]
        mark(true);
    }

    pub fn left() {
        #[cfg(debug_assertions)]
        mark(false);
    }

    /// The driver's device lifecycle is about to be entered: count it when this thread does not hold the lock.
    pub fn check_held() {
        #[cfg(debug_assertions)]
        if !HELD.try_with(|h| h.get()).unwrap_or(false) {
            OUTSIDE_LOCK.fetch_add(1, SeqCst);
        }
    }

    pub fn instance_created() {
        #[cfg(debug_assertions)]
        INSTANCES_CREATED.fetch_add(1, SeqCst);
    }

    pub fn device_created() {
        #[cfg(debug_assertions)]
        DEVICES_CREATED.fetch_add(1, SeqCst);
    }

    pub fn device_destroyed() {
        #[cfg(debug_assertions)]
        DEVICES_DESTROYED.fetch_add(1, SeqCst);
    }

    #[cfg(debug_assertions)]
    pub fn counters() -> crate::device::LifecycleCounters {
        crate::device::LifecycleCounters {
            instances_created: INSTANCES_CREATED.load(SeqCst),
            devices_created: DEVICES_CREATED.load(SeqCst),
            devices_destroyed: DEVICES_DESTROYED.load(SeqCst),
            outside_lock: OUTSIDE_LOCK.load(SeqCst),
        }
    }
}

/// Debug builds only: the lifecycle counters, for `Device::lifecycle_counters`.
#[cfg(debug_assertions)]
pub fn lifecycle_counters() -> crate::device::LifecycleCounters {
    lifecycle::counters()
}

impl Drop for WgpuBackend {
    fn drop(&mut self) {
        let _lifecycle = lifecycle_lock();
        // Resources first: each holds a reference that would otherwise keep the device alive past this point.
        self.release_all();
        debug_assert_eq!(self.live_resources(), 0);
        // Let the queue finish and wgpu run its deferred destruction, then release the device inside the lock.
        // A poll failure (device already lost, or the wait limit passed) means there is nothing left to wait for: a
        // caller that bounds its waits must not hang here on the work that already timed out.
        let _ = self.device.poll(self.wait_type());
        // SAFETY: each field is dropped exactly once, here, and never used again (the struct is being dropped).
        unsafe {
            ManuallyDrop::drop(&mut self.queue);
            ManuallyDrop::drop(&mut self.device);
        }
    }
}

/// The adapters of this machine that `open` chooses from, in order: the primary backends (Metal, Vulkan, DX12). The one
/// place adapters are enumerated, so `list_adapters` and `open` can not see different sets. The caller holds the
/// lifecycle lock.
fn candidate_adapters(instance: &wgpu::Instance) -> Vec<wgpu::Adapter> {
    lifecycle::check_held();
    let mut adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::PRIMARY));
    if adapters.is_empty() {
        // Some environments (sandboxes, remote sessions) hide the device list but still serve the default adapter.
        let opts = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        };
        if let Ok(a) = pollster::block_on(instance.request_adapter(&opts)) {
            adapters.push(a);
        }
    }
    adapters
}

/// What `open` chooses from, as plain data, for `Device::list_adapters`.
pub fn list_adapters() -> Vec<(AdapterInfo, AdapterCaps)> {
    let _lifecycle = lifecycle_lock();
    candidate_adapters(&shared_instance())
        .iter()
        .map(|a| (convert_info(&a.get_info()), caps_of(a)))
        .collect()
}

impl WgpuBackend {
    /// Enumerate the primary backends (Metal, Vulkan, DX12), refuse software adapters, pick the best hardware
    /// one (gate G2). `new_without_display_handle_from_env` lets the `WGPU_BACKEND` environment variable
    /// narrow the backend set, which is how a machine with several graphics stacks is steered.
    pub fn open() -> Result<WgpuBackend, String> {
        WgpuBackend::open_with(pick_adapter)
    }

    /// Test switch (feature `software-adapter-for-tests`, debug builds only): like `open`, but when the machine has no
    /// hardware adapter a software one (lavapipe, WARP) is taken, so a GPU-less CI lane runs this whole file.
    #[cfg(feature = "software-adapter-for-tests")]
    pub fn open_allowing_software() -> Result<WgpuBackend, String> {
        WgpuBackend::open_with(crate::adapter::pick_adapter_allowing_software)
    }

    /// The one open path: `pick` chooses among the enumerated adapters, everything else is shared.
    fn open_with(pick: fn(&[AdapterInfo]) -> Result<usize, String>) -> Result<WgpuBackend, String> {
        // Held for the whole open: adapter enumeration, `request_adapter` and `request_device` all enter the driver.
        let _lifecycle = lifecycle_lock();
        let instance = shared_instance();
        let adapters = candidate_adapters(&instance);
        let infos: Vec<AdapterInfo> = adapters.iter().map(|a| convert_info(&a.get_info())).collect();
        let best = pick(&infos)?;
        let adapter = adapters.into_iter().nth(best).ok_or("adapter list changed during selection")?;
        let l = adapter.limits();
        let limits = Limits {
            max_buffer_size: l.max_buffer_size,
            max_texture_dimension: l.max_texture_dimension_2d,
            max_workgroups_per_dimension: l.max_compute_workgroups_per_dimension,
        };
        let caps = caps_of(&adapter);
        let desc = wgpu::DeviceDescriptor {
            label: Some("wj_gpu"),
            // Every optional feature the adapter has among the ones we report, so what `caps()` says is on is on.
            required_features: adapter.features() & WANTED_FEATURES,
            required_limits: l,
            ..Default::default()
        };
        lifecycle::check_held();
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).map_err(|e| {
            format!(
                "adapter \"{}\" refused to create a device: {}",
                infos[best].name, e
            )
        })?;
        let device = OwnedDevice::new(device);
        let lost: Shared<Option<String>> = Arc::new(Mutex::new(None));
        let stray: Shared<Vec<String>> = Arc::new(Mutex::new(Vec::new()));
        {
            let lost = lost.clone();
            device.set_device_lost_callback(move |reason, message| {
                let mut slot = lock(&lost);
                if slot.is_none() {
                    *slot = Some(format!("{:?}: {}", reason, message));
                }
            });
            let stray = stray.clone();
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
                lock(&stray).push(e.to_string())
            }));
        }
        Ok(WgpuBackend {
            info: infos[best].clone(),
            limits,
            caps,
            device: ManuallyDrop::new(device),
            queue: ManuallyDrop::new(queue),
            _instance: instance,
            lost,
            stray,
            fault: Arc::new(Mutex::new(None)),
            wait_limit: None,
            next: 1,
            buffers: HashMap::new(),
            textures: HashMap::new(),
            shaders: HashMap::new(),
            compute: HashMap::new(),
            render: HashMap::new(),
        })
    }

    fn fresh(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    fn check_alive(&self) -> Result<(), String> {
        match &*lock(&self.lost) {
            Some(why) => {
                *lock(&self.fault) = Some(Fault::Lost);
                Err(format!("gpu device lost ({}): create a new Device", why))
            }
            None => Ok(()),
        }
    }

    /// Run `f` with validation, out-of-memory and internal error scopes open; any captured error, any stray
    /// asynchronous error and a lost device become an `Err` naming `what`.
    fn scoped<T>(
        &self,
        what: &str,
        f: impl FnOnce(&Self) -> Result<T, String>,
    ) -> Result<T, String> {
        *lock(&self.fault) = None;
        self.check_alive()?;
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let out = f(self);
        let mut errors: Vec<String> = Vec::new();
        for guard in [validation, oom, internal] {
            if let Some(e) = pollster::block_on(guard.pop()) {
                if matches!(e, wgpu::Error::OutOfMemory { .. }) {
                    *lock(&self.fault) = Some(Fault::OutOfMemory);
                }
                errors.push(e.to_string());
            }
        }
        errors.extend(lock(&self.stray).drain(..));
        // A device that went away mid-operation is reported as lost, not as the failure it caused.
        self.check_alive()?;
        if !errors.is_empty() {
            return Err(format!("{} failed: {}", what, errors.join("; ")));
        }
        out.map_err(|e| format!("{} failed: {}", what, e))
    }

    /// A wait for everything submitted so far, within the wait limit.
    fn wait_type(&self) -> wgpu::PollType {
        wgpu::PollType::Wait {
            submission_index: None,
            timeout: self.wait_limit,
        }
    }

    fn wait_idle(&self, what: &str) -> Result<(), String> {
        self.device.poll(self.wait_type()).map(|_| ()).map_err(|e| {
            if matches!(e, wgpu::PollError::Timeout) {
                *lock(&self.fault) = Some(Fault::Timeout);
            }
            format!("{}: waiting for the gpu failed: {}", what, e)
        })
    }

    /// Copy `len` bytes at `offset` (both 4-aligned, inside the allocation) out of `src` through a staging buffer.
    fn read_aligned(&self, src: &wgpu::Buffer, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("wj_gpu readback"),
            size: len,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        enc.copy_buffer_to_buffer(src, offset, &staging, 0, len);
        self.queue.submit([enc.finish()]);
        self.map_and_copy(&staging, len, "readback")
    }

    fn map_and_copy(
        &self,
        staging: &wgpu::Buffer,
        len: u64,
        what: &str,
    ) -> Result<Vec<u8>, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        staging
            .slice(..len)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
        self.wait_idle(what)?;
        match rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                return Err(format!(
                    "{}: mapping the staging buffer failed: {}",
                    what, e
                ))
            }
            Err(_) => return Err(format!("{}: the gpu never completed the mapping", what)),
        }
        let data = staging.slice(..len).get_mapped_range().to_vec();
        staging.unmap();
        Ok(data)
    }

    fn buffer(&self, id: u64) -> Result<&BufferEntry, String> {
        self.buffers
            .get(&id)
            .ok_or_else(|| "buffer is not live".to_string())
    }

    fn texture(&self, id: u64) -> Result<&TextureEntry, String> {
        self.textures
            .get(&id)
            .ok_or_else(|| "texture is not live".to_string())
    }

    /// Bind groups for a pass, built against the pipeline's own layouts (`layout_of` by group index).
    fn bind_groups(
        &self,
        binds: &[BindEntry],
        layout_of: &dyn Fn(u32) -> wgpu::BindGroupLayout,
    ) -> Result<Vec<(u32, wgpu::BindGroup)>, String> {
        let mut views: Vec<wgpu::TextureView> = Vec::new();
        let mut samplers: Vec<wgpu::Sampler> = Vec::new();
        // First pass creates owned views and samplers; second pass borrows them into entries.
        for b in binds {
            match &b.target {
                BindTarget::Texture(id) => views.push(
                    self.texture(*id)?
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor::default()),
                ),
                BindTarget::Sampler { filter, address } => {
                    samplers.push(self.make_sampler(*filter, *address))
                }
                BindTarget::Buffer(id) => {
                    self.buffer(*id)?;
                }
            }
        }
        let (mut vi, mut si) = (0usize, 0usize);
        let mut groups: BTreeMap<u32, Vec<wgpu::BindGroupEntry>> = BTreeMap::new();
        for b in binds {
            let resource = match &b.target {
                BindTarget::Buffer(id) => wgpu::BindingResource::Buffer(
                    self.buffer(*id)?.buffer.as_entire_buffer_binding(),
                ),
                BindTarget::Texture(_) => {
                    vi += 1;
                    wgpu::BindingResource::TextureView(&views[vi - 1])
                }
                BindTarget::Sampler { .. } => {
                    si += 1;
                    wgpu::BindingResource::Sampler(&samplers[si - 1])
                }
            };
            groups
                .entry(b.group)
                .or_default()
                .push(wgpu::BindGroupEntry {
                    binding: b.binding,
                    resource,
                });
        }
        let mut out = Vec::new();
        for (group, entries) in groups {
            let layout = layout_of(group);
            out.push((
                group,
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &layout,
                    entries: &entries,
                }),
            ));
        }
        Ok(out)
    }

    fn make_sampler(&self, filter: Filter, address: Address) -> wgpu::Sampler {
        let f = match filter {
            Filter::Nearest => wgpu::FilterMode::Nearest,
            Filter::Linear => wgpu::FilterMode::Linear,
        };
        let a = match address {
            Address::ClampToEdge => wgpu::AddressMode::ClampToEdge,
            Address::Repeat => wgpu::AddressMode::Repeat,
            Address::MirrorRepeat => wgpu::AddressMode::MirrorRepeat,
        };
        self.device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: a,
            address_mode_v: a,
            address_mode_w: a,
            mag_filter: f,
            min_filter: f,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        })
    }
}

fn convert_format(f: Format) -> wgpu::TextureFormat {
    match f {
        Format::R32Uint => wgpu::TextureFormat::R32Uint,
        Format::Rgba32Float => wgpu::TextureFormat::Rgba32Float,
        Format::Depth32Float => wgpu::TextureFormat::Depth32Float,
        Format::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
        Format::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        Format::R32Float => wgpu::TextureFormat::R32Float,
    }
}

fn convert_vertex(f: VertexFormat) -> wgpu::VertexFormat {
    match f {
        VertexFormat::Float32 => wgpu::VertexFormat::Float32,
        VertexFormat::Float32x2 => wgpu::VertexFormat::Float32x2,
        VertexFormat::Float32x3 => wgpu::VertexFormat::Float32x3,
        VertexFormat::Float32x4 => wgpu::VertexFormat::Float32x4,
        VertexFormat::Uint32 => wgpu::VertexFormat::Uint32,
        VertexFormat::Uint32x2 => wgpu::VertexFormat::Uint32x2,
        VertexFormat::Uint32x3 => wgpu::VertexFormat::Uint32x3,
        VertexFormat::Uint32x4 => wgpu::VertexFormat::Uint32x4,
    }
}

fn align4(v: u64) -> Result<u64, String> {
    v.checked_next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
        .ok_or_else(|| {
            format!(
                "{} bytes cannot be rounded up to 4 without overflowing u64",
                v
            )
        })
}

fn clear_color(clear: &[f64]) -> wgpu::Color {
    let c = |i: usize| clear.get(i).copied().unwrap_or(0.0);
    wgpu::Color {
        r: c(0),
        g: c(1),
        b: c(2),
        a: if clear.len() < 4 { 1.0 } else { c(3) },
    }
}

impl Backend for WgpuBackend {
    fn info(&self) -> AdapterInfo {
        self.info.clone()
    }
    fn supports_precise_math(&self) -> bool {
        false
    }
    fn supports_native_f64(&self) -> bool {
        self.caps.shader_f64
    }
    fn limits(&self) -> Limits {
        self.limits
    }
    fn caps(&self) -> AdapterCaps {
        self.caps
    }

    fn create_buffer(&mut self, kind: BufferKind, size: u64) -> Result<u64, String> {
        if size == 0 {
            return Err("buffer size must be greater than zero".to_string());
        }
        let alloc = align4(size)?;
        let usage = match kind {
            BufferKind::Storage => wgpu::BufferUsages::STORAGE,
            BufferKind::Uniform => wgpu::BufferUsages::UNIFORM,
            BufferKind::Index => wgpu::BufferUsages::INDEX,
            BufferKind::Vertex => wgpu::BufferUsages::VERTEX,
        } | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST;
        let buffer = self.scoped("create_buffer", |s| {
            Ok(s.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: alloc,
                usage,
                mapped_at_creation: false,
            }))
        })?;
        let id = self.fresh();
        self.buffers.insert(id, BufferEntry { buffer, alloc });
        Ok(id)
    }

    fn write_buffer(&mut self, id: u64, offset: u64, data: &[u8]) -> Result<(), String> {
        let (alloc, aligned) = {
            let e = self.buffer(id)?;
            (
                e.alloc,
                offset.is_multiple_of(4) && data.len().is_multiple_of(4),
            )
        };
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|e| *e <= alloc)
            .ok_or_else(|| {
                format!(
                    "write of {} bytes at offset {} overruns a {} byte buffer",
                    data.len(),
                    offset,
                    alloc
                )
            })?;
        if data.is_empty() {
            return Ok(());
        }
        if aligned {
            return self.scoped("write_buffer", |s| {
                s.queue.write_buffer(&s.buffer(id)?.buffer, offset, data);
                Ok(())
            });
        }
        // Unaligned: read the covering 4-aligned span, patch it, write it back.
        let start = offset / 4 * 4;
        let span_end = align4(end)?;
        let mut span = self.scoped("write_buffer", |s| {
            s.read_aligned(&s.buffer(id)?.buffer, start, span_end - start)
        })?;
        let at = (offset - start) as usize;
        span[at..at + data.len()].copy_from_slice(data);
        self.scoped("write_buffer", |s| {
            s.queue.write_buffer(&s.buffer(id)?.buffer, start, &span);
            Ok(())
        })
    }

    fn read_buffer(&mut self, id: u64, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        let alloc = self.buffer(id)?.alloc;
        let end = offset
            .checked_add(len)
            .filter(|e| *e <= alloc)
            .ok_or_else(|| {
                format!(
                    "read of {} bytes at offset {} overruns a {} byte buffer",
                    len, offset, alloc
                )
            })?;
        if len == 0 {
            return Ok(Vec::new());
        }
        let start = offset / 4 * 4;
        let span = self.scoped("read_buffer", |s| {
            s.read_aligned(&s.buffer(id)?.buffer, start, align4(end)? - start)
        })?;
        let at = (offset - start) as usize;
        let n = usize::try_from(len).map_err(|_| {
            format!(
                "read of {} bytes does not fit this platform's address space",
                len
            )
        })?;
        Ok(span[at..at + n].to_vec())
    }

    fn create_texture(&mut self, desc: &TextureDesc) -> Result<u64, String> {
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        if desc.render_target {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
        let texture = self.scoped("create_texture", |s| {
            Ok(s.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: desc.width,
                    height: desc.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: desc.mips,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: convert_format(desc.format),
                usage,
                view_formats: &[],
            }))
        })?;
        let id = self.fresh();
        self.textures.insert(
            id,
            TextureEntry {
                texture,
                desc: desc.clone(),
            },
        );
        Ok(id)
    }

    fn write_texture(&mut self, id: u64, mip: u32, data: &[u8]) -> Result<(), String> {
        let desc = self.texture(id)?.desc.clone();
        if mip >= desc.mips {
            return Err(format!(
                "mip {} is out of range (texture has {})",
                mip, desc.mips
            ));
        }
        let want = mip_bytes(&desc, mip)?;
        if data.len() as u64 != want {
            return Err(format!(
                "texture write of {} bytes does not match the {} bytes of mip {}",
                data.len(),
                want,
                mip
            ));
        }
        let (w, h) = mip_size(&desc, mip);
        let row = w
            .checked_mul(desc.format.bytes_per_texel())
            .ok_or("a texture row overflows u32")?;
        self.scoped("write_texture", |s| {
            s.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &s.texture(id)?.texture,
                    mip_level: mip,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            Ok(())
        })
    }

    fn read_texture_padded(&mut self, id: u64, mip: u32) -> Result<PaddedImage, String> {
        let desc = self.texture(id)?.desc.clone();
        if mip >= desc.mips {
            return Err(format!(
                "mip {} is out of range (texture has {})",
                mip, desc.mips
            ));
        }
        let (w, h) = mip_size(&desc, mip);
        let stride = padded_bytes_per_row(w, desc.format.bytes_per_texel())?;
        let total = u64::from(stride)
            .checked_mul(u64::from(h))
            .ok_or_else(|| format!("{} rows of {} bytes overflow u64", h, stride))?;
        let aspect = if desc.format.is_depth() {
            wgpu::TextureAspect::DepthOnly
        } else {
            wgpu::TextureAspect::All
        };
        let data = self.scoped("read_texture", |s| {
            let staging = s.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("wj_gpu texture readback"),
                size: total,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut enc = s
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &s.texture(id)?.texture,
                    mip_level: mip,
                    origin: wgpu::Origin3d::ZERO,
                    aspect,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(stride),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            s.queue.submit([enc.finish()]);
            s.map_and_copy(&staging, total, "read_texture")
        })?;
        Ok(PaddedImage {
            data,
            bytes_per_row: stride,
            width: w,
            height: h,
        })
    }

    fn create_shader(&mut self, wgsl: &str) -> Result<u64, String> {
        if wgsl.trim().is_empty() {
            return Err("shader source is empty".to_string());
        }
        let module = self.scoped("create_shader", |s| {
            Ok(s.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(wgsl)),
            }))
        })?;
        let id = self.fresh();
        self.shaders.insert(id, module);
        Ok(id)
    }

    fn create_compute_pipeline(&mut self, shader: u64, entry: &str) -> Result<u64, String> {
        let pipeline = self
            .scoped("create_compute_pipeline", |s| {
                let module = s.shaders.get(&shader).ok_or("shader is not live")?;
                Ok(s.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: None,
                        layout: None,
                        module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: None,
                    }))
            })
            .map_err(|e| format!("compute entry point `{}`: {}", entry, e))?;
        let id = self.fresh();
        self.compute.insert(id, pipeline);
        Ok(id)
    }

    fn create_render_pipeline(&mut self, d: &RenderPipelineDesc) -> Result<u64, String> {
        let mut attrs = Vec::new();
        let mut offset: u64 = 0;
        for (i, v) in d.vertex_layout.iter().enumerate() {
            attrs.push(wgpu::VertexAttribute {
                format: convert_vertex(*v),
                offset,
                shader_location: i as u32,
            });
            offset += v.size();
        }
        let targets: Vec<Option<wgpu::ColorTargetState>> = d
            .colors
            .iter()
            .map(|f| {
                Some(wgpu::ColorTargetState {
                    format: convert_format(*f),
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })
            })
            .collect();
        let topology = match d.topology {
            Topology::TriangleList => wgpu::PrimitiveTopology::TriangleList,
            Topology::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
            Topology::LineList => wgpu::PrimitiveTopology::LineList,
            Topology::PointList => wgpu::PrimitiveTopology::PointList,
        };
        let strip_index_format =
            matches!(d.topology, Topology::TriangleStrip).then_some(wgpu::IndexFormat::Uint32);
        let cull_mode = match d.cull {
            Cull::None => None,
            Cull::Front => Some(wgpu::Face::Front),
            Cull::Back => Some(wgpu::Face::Back),
        };
        let depth_stencil = d.depth.map(|f| wgpu::DepthStencilState {
            format: convert_format(f),
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        });
        let pipeline = self
            .scoped("create_render_pipeline", |s| {
                let module = s.shaders.get(&d.shader).ok_or("shader is not live")?;
                Ok(s.device
                    .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: None,
                        layout: None,
                        vertex: wgpu::VertexState {
                            module,
                            entry_point: Some(&d.vs),
                            compilation_options: Default::default(),
                            buffers: &[wgpu::VertexBufferLayout {
                                array_stride: offset,
                                step_mode: wgpu::VertexStepMode::Vertex,
                                attributes: &attrs,
                            }],
                        },
                        primitive: wgpu::PrimitiveState {
                            topology,
                            strip_index_format,
                            cull_mode,
                            ..Default::default()
                        },
                        depth_stencil,
                        multisample: wgpu::MultisampleState::default(),
                        fragment: Some(wgpu::FragmentState {
                            module,
                            entry_point: Some(&d.fs),
                            compilation_options: Default::default(),
                            targets: &targets,
                        }),
                        multiview_mask: None,
                        cache: None,
                    }))
            })
            .map_err(|e| format!("render entry points `{}`/`{}`: {}", d.vs, d.fs, e))?;
        let id = self.fresh();
        self.render.insert(id, pipeline);
        Ok(id)
    }

    fn submit(&mut self, pass: &PassDesc) -> Result<(), String> {
        let what = match pass.kind {
            PassKind::Compute { .. } => "compute pass",
            PassKind::Render { .. } => "render pass",
        };
        self.scoped(what, |s| {
            let mut enc = s
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            match &pass.kind {
                PassKind::Compute { pipeline } => {
                    let p = s
                        .compute
                        .get(pipeline)
                        .ok_or("compute pipeline is not live")?;
                    let groups = s.bind_groups(&pass.binds, &|g| p.get_bind_group_layout(g))?;
                    let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: None,
                        timestamp_writes: None,
                    });
                    cp.set_pipeline(p);
                    for (g, bg) in &groups {
                        cp.set_bind_group(*g, bg, &[]);
                    }
                    for d in &pass.dispatches {
                        cp.dispatch_workgroups(d[0], d[1], d[2]);
                    }
                    drop(cp);
                }
                PassKind::Render { pipeline } => {
                    let p = s
                        .render
                        .get(pipeline)
                        .ok_or("render pipeline is not live")?;
                    let groups = s.bind_groups(&pass.binds, &|g| p.get_bind_group_layout(g))?;
                    let color_views: Vec<wgpu::TextureView> = pass
                        .colors
                        .iter()
                        .map(|c| {
                            Ok(s.texture(c.texture)?
                                .texture
                                .create_view(&wgpu::TextureViewDescriptor::default()))
                        })
                        .collect::<Result<_, String>>()?;
                    let attachments: Vec<Option<wgpu::RenderPassColorAttachment>> = pass
                        .colors
                        .iter()
                        .zip(&color_views)
                        .map(|(c, view)| {
                            Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(clear_color(&c.clear)),
                                    store: wgpu::StoreOp::Store,
                                },
                            })
                        })
                        .collect();
                    let depth_view = match pass.depth {
                        Some((id, _)) => Some(
                            s.texture(id)?
                                .texture
                                .create_view(&wgpu::TextureViewDescriptor::default()),
                        ),
                        None => None,
                    };
                    let depth_attachment = match (&depth_view, pass.depth) {
                        (Some(view), Some((_, value))) => {
                            Some(wgpu::RenderPassDepthStencilAttachment {
                                view,
                                depth_ops: Some(wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(value),
                                    store: wgpu::StoreOp::Store,
                                }),
                                stencil_ops: None,
                            })
                        }
                        _ => None,
                    };
                    let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &attachments,
                        depth_stencil_attachment: depth_attachment,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    rp.set_pipeline(p);
                    for (g, bg) in &groups {
                        rp.set_bind_group(*g, bg, &[]);
                    }
                    for d in &pass.draws {
                        rp.set_vertex_buffer(0, s.buffer(d.vertex_buffer)?.buffer.slice(..));
                        rp.set_index_buffer(
                            s.buffer(d.index_buffer)?.buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                        rp.draw_indexed(0..d.index_count, 0, 0..d.instances);
                    }
                    drop(rp);
                }
            }
            s.queue.submit([enc.finish()]);
            s.wait_idle(what)
        })
    }

    fn release(&mut self, kind: ResourceKind, id: u64) {
        match kind {
            ResourceKind::Buffer => {
                if let Some(b) = self.buffers.remove(&id) {
                    b.buffer.destroy();
                }
            }
            ResourceKind::Texture => {
                if let Some(t) = self.textures.remove(&id) {
                    t.texture.destroy();
                }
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
        for (_, b) in self.buffers.drain() {
            b.buffer.destroy();
        }
        for (_, t) in self.textures.drain() {
            t.texture.destroy();
        }
        self.shaders.clear();
        self.compute.clear();
        self.render.clear();
    }

    fn live_resources(&self) -> u64 {
        (self.buffers.len()
            + self.textures.len()
            + self.shaders.len()
            + self.compute.len()
            + self.render.len()) as u64
    }

    fn set_wait_limit(&mut self, limit: Option<Duration>) {
        self.wait_limit = limit;
    }
    fn take_fault(&mut self) -> Option<Fault> {
        lock(&self.fault).take()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_noncompliant_adapter_flag_is_set_only_under_its_test_feature() {
        let on = super::instance_descriptor()
            .flags
            .contains(wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER);
        assert_eq!(on, cfg!(feature = "noncompliant-adapter-for-tests"));
    }
}
