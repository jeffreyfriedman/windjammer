//! The real device (feature `wgpu`): kernels lowered by `lower` run through the `wj_gpu` runtime on the best hardware
//! adapter (software adapters are refused). A width is admitted only when its contract probe (`probe`) passes, and f64
//! only on an adapter with native 64-bit floats: never emulated, never narrowed; without it f64 stays on the CPU.
//!
//! Every wait on the GPU is bounded by the job's deadline; a lost device, a timeout or an out-of-memory is the job's
//! error (the worker stops after repeated device faults), never a hang and never a wrong answer.

use crate::caps::Caps;
use crate::device::{Admitted, Device, DeviceError, Output};
use crate::kir::{self, Kernel, Width};
use crate::lower;
use crate::probe::{self, Report};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use wj_gpu::{AdapterCaps, AdapterInfo, Fault, Handle};

/// Pipelines kept per process (by shader text); past this the cache is emptied.
const PIPELINES: usize = 64;
/// The wait limit of a probe kernel.
const PROBE_MS: u64 = 10_000;
/// Fallback reasons kept per device (a long run of refused launches cannot grow the list without bound).
const MAX_REASONS: usize = 256;

/// Every adapter this machine has (software ones included), and the index `open` would pick, or why none.
pub fn adapters() -> (Vec<(AdapterInfo, AdapterCaps)>, Result<usize, String>) {
    let all = wj_gpu::Device::list_adapters();
    let infos: Vec<AdapterInfo> = all.iter().map(|(info, _)| info.clone()).collect();
    (all, wj_gpu::pick_adapter(&infos))
}

/// Whether an adapter runs f64 kernels natively: 64-bit floats, and the 64-bit integers the lowered kernels bit-cast
/// them through.
pub fn native_f64(caps: &AdapterCaps) -> bool {
    caps.shader_f64 && caps.shader_int64
}

/// A key for the adapter and driver: letters, digits and `.-_:` only.
pub fn key_of(i: &AdapterInfo) -> String {
    format!("{}:{}:{}", i.backend, i.name, i.driver).chars().map(|c| if c.is_ascii_alphanumeric() || ".-_:".contains(c) { c } else { '_' }).collect()
}

pub struct GpuDevice {
    rt: wj_gpu::Device,
    info: AdapterInfo,
    admitted: Admitted,
    pipelines: HashMap<String, (Handle, Handle)>,
    /// The probe of each width (f64 is `None` without native f64).
    pub f32_probe: Report,
    pub f64_probe: Option<Report>,
    caps: AdapterCaps,
    /// Why launches took the CPU instead (a kernel past the adapter's binding limits), oldest first.
    fallbacks: Vec<String>,
}

impl GpuDevice {
    /// Open the best hardware adapter and probe it. `Err`: no hardware adapter (the reason).
    pub fn open() -> Result<GpuDevice, String> {
        Ok(Self::with_runtime(wj_gpu::Device::open()?))
    }

    fn with_runtime(rt: wj_gpu::Device) -> GpuDevice {
        let info = rt.adapter_info();
        let caps = rt.caps();
        let mut d = GpuDevice { rt, info, admitted: Admitted { f32: false, f64: false }, pipelines: HashMap::new(), f32_probe: Report::default(), f64_probe: None, caps, fallbacks: Vec::new() };
        d.f32_probe = d.probe(Width::F32);
        d.admitted.f32 = d.f32_probe.passed();
        if d.native_f64() {
            let r = d.probe(Width::F64);
            d.admitted.f64 = r.passed();
            d.f64_probe = Some(r);
        }
        d
    }

    /// Test-only (feature `software-adapter-for-tests`): like `open`, but a software adapter is taken when there is
    /// no hardware one. `serve` never calls this.
    #[cfg(feature = "software-adapter-for-tests")]
    pub fn open_allowing_software() -> Result<GpuDevice, String> {
        Ok(Self::with_runtime(wj_gpu::Device::open_allowing_software()?))
    }

    /// Whether the adapter is a software rasterizer (only reachable through the test-only switch).
    pub fn is_software(&self) -> bool {
        wj_gpu::check_adapter(&self.info).is_err()
    }

    /// `ADAPTER: <name> (<backend>, software|hardware) type=<device type>`: which adapter ran, for every GPU test result
    /// and the verify script's summary.
    pub fn adapter_line(&self) -> String {
        let kind = if self.is_software() { "software" } else { "hardware" };
        format!("ADAPTER: {} ({}, {kind}) type={}", self.info.name, self.info.backend, self.info.kind.name())
    }

    /// What the adapter offers.
    pub fn caps(&self) -> AdapterCaps {
        self.caps
    }

    /// Whether the adapter runs f64 kernels natively (see `native_f64`).
    pub fn native_f64(&self) -> bool {
        native_f64(&self.caps)
    }

    /// Test hook: pretend the adapter has these caps (a lower binding limit).
    pub fn set_caps(&mut self, caps: AdapterCaps) {
        self.caps = caps;
    }

    /// The reasons launches took the CPU, oldest first.
    pub fn fallback_reasons(&self) -> &[String] {
        &self.fallbacks
    }

    /// Record why a launch took the CPU, and say it once on stderr (the last reason is not repeated). The list keeps
    /// the newest `MAX_REASONS`: when full, the oldest goes, so a new cause is never lost.
    fn note(&mut self, why: String) {
        if self.fallbacks.last() == Some(&why) {
            return;
        }
        eprintln!("wj-gpu-worker: the device cannot run this kernel, the CPU computes it: {why}");
        if self.fallbacks.len() == MAX_REASONS {
            self.fallbacks.remove(0);
        }
        self.fallbacks.push(why);
    }

    /// Why width `w` is not admitted: what its contract probe found, or that the adapter has no native f64.
    fn not_admitted(&self, w: Width) -> String {
        let (name, report) = match w {
            Width::F32 => ("f32", Some(&self.f32_probe)),
            Width::F64 => ("f64", self.f64_probe.as_ref()),
        };
        match report {
            Some(r) => format!("{name} is not admitted on {}: its contract probe failed, first failure {}", key_of(&self.info), r.first.as_deref().unwrap_or("(none recorded)")),
            None => format!("{name} is not admitted on {}: the adapter has no native 64-bit floats", key_of(&self.info)),
        }
    }

    /// Why this lowered kernel cannot be bound on this adapter, or `None`: too many storage buffers, or a `params`
    /// uniform past the uniform binding size.
    fn bind_refusal(&self, l: &lower::Lowered) -> Option<String> {
        let storage = lower::storage_bindings(&l.wgsl);
        if storage > self.caps.max_storage_buffers_per_shader_stage as usize {
            return Some(format!("kernel binds {storage} storage buffers, adapter allows {}", self.caps.max_storage_buffers_per_shader_stage));
        }
        let bytes = lower::uniform_bytes(l.params.len());
        if bytes > self.caps.max_uniform_buffer_binding_size {
            return Some(format!("kernel params need a {bytes}-byte uniform, adapter allows {}", self.caps.max_uniform_buffer_binding_size));
        }
        None
    }

    /// Run on the device; when the kernel cannot run there (a width the probe did not admit, a binding limit, or any
    /// other refusal: each leaves a recorded reason) compute it on the CPU with the reference semantics. Never panics and
    /// never errors for a lane that can run on the CPU.
    pub fn run_or_cpu(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError> {
        match self.run(k, deadline) {
            Err(DeviceError::Unsupported) => crate::fake::FakeDevice::new(self.admitted, crate::fake::Fault::None).run(k, deadline),
            r => r,
        }
    }

    pub fn info(&self) -> &AdapterInfo {
        &self.info
    }

    fn probe(&mut self, w: Width) -> Report {
        probe::probe(w, &mut |k| self.launch(k, Instant::now() + Duration::from_millis(PROBE_MS)))
    }

    /// What the probe found, one line per width.
    pub fn probe_lines(&self) -> String {
        let f64 = match &self.f64_probe {
            Some(r) => r.to_string(),
            None => "not probed: the adapter has no native 64-bit floats (f64 stays on the CPU)".into(),
        };
        format!("f32 probe: {}\nf64 probe: {f64}\n", self.f32_probe)
    }

    /// The job error for a runtime call that failed with `err`: the device's own fault when it reported one, else a
    /// refusal of this kernel (a shader the driver did not compile, say), recorded with its reason.
    fn fault(&mut self, err: String) -> DeviceError {
        match self.rt.take_fault() {
            Some(Fault::Lost) => DeviceError::Lost,
            Some(Fault::Timeout) => DeviceError::Timeout,
            Some(Fault::OutOfMemory) => DeviceError::OutOfMemory,
            None => {
                self.note(format!("the device refused the call: {err}"));
                DeviceError::Unsupported
            }
        }
    }

    fn pipeline(&mut self, wgsl: &str) -> Result<Handle, DeviceError> {
        if let Some((_, p)) = self.pipelines.get(wgsl) {
            return Ok(*p);
        }
        if self.pipelines.len() >= PIPELINES {
            for (_, (s, p)) in self.pipelines.drain() {
                let _ = self.rt.release(p);
                let _ = self.rt.release(s);
            }
        }
        let s = self.rt.create_shader(wgsl).map_err(|e| self.fault(e))?;
        let p = match self.rt.create_compute_pipeline(s, "main") {
            Ok(p) => p,
            Err(err) => {
                let e = self.fault(err);
                let _ = self.rt.release(s);
                return Err(e);
            }
        };
        self.pipelines.insert(wgsl.to_string(), (s, p));
        Ok(p)
    }

    /// Validate, lower and check the binding limits of a kernel. Every `Unsupported` leaves a recorded reason.
    fn prepare(&mut self, k: &Kernel) -> Result<lower::Lowered, DeviceError> {
        if k.width == Width::F64 && !self.native_f64() {
            self.note(self.not_admitted(Width::F64));
            return Err(DeviceError::Unsupported);
        }
        let unlimited = Caps { max_ops: usize::MAX, max_bufs: usize::MAX, max_unis: usize::MAX, max_lanes: u64::MAX, max_elems: u64::MAX, ..Caps::default() };
        let tys = kir::validate(k, &unlimited).map_err(|e| {
            self.note(format!("the kernel failed validation: {}", e.text()));
            DeviceError::Unsupported
        })?;
        let l = lower::lower(k, &tys).ok_or(DeviceError::OutOfMemory)?;
        if let Some(why) = self.bind_refusal(&l) {
            self.note(why);
            return Err(DeviceError::Unsupported);
        }
        Ok(l)
    }

    /// Run a kernel `kir::validate` accepts, whatever the admitted widths (the probe runs through here).
    fn launch(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError> {
        let l = self.prepare(k)?;
        self.execute(k, &l, deadline)
    }

    fn execute(&mut self, k: &Kernel, l: &lower::Lowered, deadline: Instant) -> Result<Output, DeviceError> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(DeviceError::Timeout);
        }
        self.rt.set_wait_limit(Some(left));
        let p = self.pipeline(&l.wgsl)?;
        let flags = vec![0u32; k.n as usize];
        let mut made: Vec<Handle> = Vec::new();
        let r = self.dispatch(p, l, &flags, &mut made);
        for h in made {
            let _ = self.rt.release(h);
        }
        let (out, fl) = r?;
        if Instant::now() > deadline {
            return Err(DeviceError::Timeout);
        }
        Ok(lower::unpack(k, l, &out, &fl))
    }

    /// Test hook: run on the device whatever the contract probe said about the width (so the launch geometry, e.g. a
    /// dispatch past 65535 workgroups, is exercised on an adapter whose probe rejects it, such as a software one with
    /// non-IEEE signed zeros). The answer is not verified: the caller compares it with the CPU's.
    pub fn run_without_admission(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError> {
        self.launch(k, deadline)
    }

    fn dispatch(&mut self, p: Handle, l: &lower::Lowered, flags: &[u32], made: &mut Vec<Handle>) -> Result<(Vec<u32>, Vec<u32>), DeviceError> {
        let mut bufs = Vec::with_capacity(4);
        let params = lower::uniform_words(&l.params);
        for (j, words) in [&params[..], &l.inp[..], &l.out[..], flags].into_iter().enumerate() {
            let bytes = bytes_of(words);
            let kind = if j == 0 { "uniform" } else { "storage" };
            let h = self.rt.create_buffer(kind, bytes.len() as u64).map_err(|e| self.fault(e))?;
            made.push(h);
            self.rt.write_buffer(h, 0, &bytes).map_err(|e| self.fault(e))?;
            bufs.push(h);
        }
        let binds: Vec<(u32, u32, Handle)> = bufs.iter().enumerate().map(|(j, h)| (0, j as u32, *h)).collect();
        self.rt.dispatch(p, &binds, [l.groups[0], l.groups[1], 1]).map_err(|e| self.fault(e))?;
        let out = self.rt.read_buffer(bufs[2], 0, 4 * l.out.len() as u64).map_err(|e| self.fault(e))?;
        let fl = self.rt.read_buffer(bufs[3], 0, 4 * flags.len() as u64).map_err(|e| self.fault(e))?;
        Ok((words_of(&out), words_of(&fl)))
    }
}

fn bytes_of(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn words_of(b: &[u8]) -> Vec<u32> {
    b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

impl Device for GpuDevice {
    fn key(&self) -> String {
        key_of(&self.info)
    }

    fn admitted(&self) -> Admitted {
        self.admitted
    }

    fn run(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError> {
        // the binding limits first: a kernel past them is refused for that reason whatever the probe said
        let l = self.prepare(k)?;
        if !self.admitted.admits(k.width) {
            let why = self.not_admitted(k.width);
            self.note(why);
            return Err(DeviceError::Unsupported);
        }
        self.execute(k, &l, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device over the fake runtime (no GPU needed): enough to exercise the binding-limit decision.
    fn fake_device() -> GpuDevice {
        GpuDevice::with_runtime(wj_gpu::Device::new(Box::new(wj_gpu::FakeBackend::hardware())).expect("fake runtime"))
    }

    fn cpu(k: &Kernel) -> Output {
        crate::fake::FakeDevice::new(Admitted { f32: true, f64: true }, crate::fake::Fault::None).run(k, Instant::now() + Duration::from_secs(20)).unwrap()
    }

    #[test]
    fn a_kernel_past_the_storage_binding_limit_takes_the_cpu_with_a_reason_and_the_right_answer() {
        let mut d = fake_device();
        d.set_caps(AdapterCaps { max_storage_buffers_per_shader_stage: 2, ..AdapterCaps::BASELINE });
        let k = lower::tests::ten_word_params();
        let dl = Instant::now() + Duration::from_secs(20);
        assert_eq!(d.launch(&k, dl).unwrap_err(), DeviceError::Unsupported);
        assert!(d.fallback_reasons().last().expect("a reason").contains("3 storage buffers, adapter allows 2"), "{:?}", d.fallback_reasons());
        assert_eq!(d.run_or_cpu(&k, dl).expect("the CPU answers"), cpu(&k));
        assert_eq!(cpu(&k).outs[0], vec![1.0; 8]);
    }

    #[test]
    fn params_past_the_uniform_binding_size_take_the_cpu_with_a_reason() {
        let mut d = fake_device();
        // ten words need a 48-byte uniform
        d.set_caps(AdapterCaps { max_uniform_buffer_binding_size: 32, ..AdapterCaps::BASELINE });
        let k = lower::tests::ten_word_params();
        let dl = Instant::now() + Duration::from_secs(20);
        assert_eq!(d.launch(&k, dl).unwrap_err(), DeviceError::Unsupported);
        assert!(d.fallback_reasons().last().expect("a reason").contains("48-byte uniform, adapter allows 32"), "{:?}", d.fallback_reasons());
        assert_eq!(d.run_or_cpu(&k, dl).expect("the CPU answers"), cpu(&k));
    }

    /// The fake runtime runs no real shader, so its probe fails and no width is admitted: the situation of an adapter
    /// whose probe rejects it (llvmpipe: signed zeros). `run` must still say why, and the limit comes first.
    #[test]
    fn a_declined_run_names_the_binding_limit_even_when_the_width_is_not_admitted() {
        let mut d = fake_device();
        assert!(!d.admitted().f32, "the fake runtime must not pass the probe: {}", d.probe_lines());
        d.set_caps(AdapterCaps { max_storage_buffers_per_shader_stage: 2, ..AdapterCaps::BASELINE });
        let k = lower::tests::ten_word_params();
        let dl = Instant::now() + Duration::from_secs(20);
        assert_eq!(d.run(&k, dl).unwrap_err(), DeviceError::Unsupported);
        assert!(d.fallback_reasons().iter().any(|r| r.contains("3 storage buffers, adapter allows 2")), "{:?}", d.fallback_reasons());
        assert_eq!(d.run_or_cpu(&k, dl).expect("the CPU answers"), cpu(&k));
    }

    #[test]
    fn a_width_the_probe_rejected_stays_on_the_cpu_with_the_probe_failure_as_the_reason() {
        let mut d = fake_device();
        let k = lower::tests::ten_word_params();
        let dl = Instant::now() + Duration::from_secs(20);
        assert_eq!(d.run(&k, dl).unwrap_err(), DeviceError::Unsupported);
        let first = d.f32_probe.first.clone().expect("the fake runtime fails its probe");
        let why = d.fallback_reasons().last().expect("a reason").clone();
        assert!(why.contains("f32 is not admitted") && why.contains("contract probe failed") && why.contains(&first), "{why}");
        // the CPU answers, and the device was not asked to run an unverified width
        let before = d.fallback_reasons().len();
        assert_eq!(d.run_or_cpu(&k, dl).expect("the CPU answers"), cpu(&k));
        assert!(d.fallback_reasons().len() <= before + 1);
    }

    #[test]
    fn the_reason_list_does_not_repeat_itself_or_grow_without_bound() {
        let mut d = fake_device();
        d.note("x".into());
        d.note("x".into());
        assert_eq!(d.fallback_reasons().iter().filter(|r| *r == "x").count(), 1);
        for i in 0..2 * MAX_REASONS {
            d.note(format!("r{i}"));
        }
        assert_eq!(d.fallback_reasons().len(), MAX_REASONS);
        // the newest are kept: a new cause after the list filled is not lost
        assert_eq!(d.fallback_reasons().last().map(String::as_str), Some(format!("r{}", 2 * MAX_REASONS - 1).as_str()));
        assert_eq!(d.fallback_reasons().first().map(String::as_str), Some(format!("r{MAX_REASONS}").as_str()));
    }

    /// Every way `prepare` refuses a kernel leaves a reason: here, a kernel `kir::validate` rejects.
    #[test]
    fn a_kernel_that_fails_validation_leaves_a_reason() {
        let mut d = fake_device();
        let mut k = lower::tests::ten_word_params();
        k.bufs[0].written = false; // a store into a buffer not declared written
        let dl = Instant::now() + Duration::from_secs(20);
        assert_eq!(d.launch(&k, dl).unwrap_err(), DeviceError::Unsupported);
        let why = d.fallback_reasons().last().expect("a reason");
        assert!(why.contains("the kernel failed validation"), "{why}");
    }

    /// A runtime call that fails without a device fault (the driver refused the shader) leaves its error as the reason.
    #[test]
    fn a_refused_runtime_call_without_a_fault_leaves_a_reason() {
        let mut d = fake_device();
        assert_eq!(d.pipeline("   ").unwrap_err(), DeviceError::Unsupported);
        let why = d.fallback_reasons().last().expect("a reason");
        assert!(why.contains("the device refused the call") && why.contains("shader source is empty"), "{why}");
    }

    #[test]
    fn a_kernel_within_the_limits_is_not_refused() {
        let mut d = fake_device();
        d.set_caps(AdapterCaps { max_storage_buffers_per_shader_stage: 3, max_uniform_buffer_binding_size: 48, ..AdapterCaps::BASELINE });
        let k = lower::tests::ten_word_params();
        let tys = kir::validate(&k, &Caps::default()).unwrap();
        let l = lower::lower(&k, &tys).unwrap();
        assert_eq!(d.bind_refusal(&l), None);
    }
}
