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
use wj_gpu::{AdapterInfo, Fault, Handle};

/// Pipelines kept per process (by shader text); past this the cache is emptied.
const PIPELINES: usize = 64;
/// The wait limit of a probe kernel.
const PROBE_MS: u64 = 10_000;

/// Every adapter this machine has (software ones included), and the index `open` would pick, or why none.
pub fn adapters() -> (Vec<AdapterInfo>, Result<usize, String>) {
    let all = wj_gpu::wgpu_backend::list_adapters();
    let pick = wj_gpu::pick_adapter(&all);
    (all, pick)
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
}

impl GpuDevice {
    /// Open the best hardware adapter and probe it. `Err`: no hardware adapter (the reason).
    pub fn open() -> Result<GpuDevice, String> {
        let backend = wj_gpu::wgpu_backend::WgpuBackend::open()?;
        let rt = wj_gpu::Device::new(Box::new(backend))?;
        Ok(Self::with_runtime(rt))
    }

    fn with_runtime(rt: wj_gpu::Device) -> GpuDevice {
        let info = rt.adapter_info();
        let mut d = GpuDevice { rt, info, admitted: Admitted { f32: false, f64: false }, pipelines: HashMap::new(), f32_probe: Report::default(), f64_probe: None };
        d.f32_probe = d.probe(Width::F32);
        d.admitted.f32 = d.f32_probe.passed();
        if d.info.native_f64 {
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
        let backend = wj_gpu::wgpu_backend::WgpuBackend::open_allowing_software()?;
        let rt = wj_gpu::Device::new_allowing_software(Box::new(backend))?;
        Ok(Self::with_runtime(rt))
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

    fn fault(&mut self) -> DeviceError {
        match self.rt.take_fault() {
            Some(Fault::Lost) => DeviceError::Lost,
            Some(Fault::Timeout) => DeviceError::Timeout,
            Some(Fault::OutOfMemory) => DeviceError::OutOfMemory,
            None => DeviceError::Unsupported,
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
        let s = self.rt.create_shader(wgsl).map_err(|_| self.fault())?;
        let p = match self.rt.create_compute_pipeline(s, "main") {
            Ok(p) => p,
            Err(_) => {
                let e = self.fault();
                let _ = self.rt.release(s);
                return Err(e);
            }
        };
        self.pipelines.insert(wgsl.to_string(), (s, p));
        Ok(p)
    }

    /// Run a kernel `kir::validate` accepts, whatever the admitted widths (the probe runs through here).
    fn launch(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError> {
        if k.width == Width::F64 && !self.info.native_f64 {
            return Err(DeviceError::Unsupported);
        }
        let unlimited = Caps { max_ops: usize::MAX, max_bufs: usize::MAX, max_unis: usize::MAX, max_lanes: u64::MAX, max_elems: u64::MAX, ..Caps::default() };
        let tys = kir::validate(k, &unlimited).map_err(|_| DeviceError::Unsupported)?;
        let l = lower::lower(k, &tys).ok_or(DeviceError::OutOfMemory)?;
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(DeviceError::Timeout);
        }
        self.rt.set_wait_limit(Some(left));
        let p = self.pipeline(&l.wgsl)?;
        let flags = vec![0u32; k.n as usize];
        let mut made: Vec<Handle> = Vec::new();
        let r = self.dispatch(p, &l, &flags, &mut made);
        for h in made {
            let _ = self.rt.release(h);
        }
        let (out, fl) = r?;
        if Instant::now() > deadline {
            return Err(DeviceError::Timeout);
        }
        Ok(lower::unpack(k, &l, &out, &fl))
    }

    fn dispatch(&mut self, p: Handle, l: &lower::Lowered, flags: &[u32], made: &mut Vec<Handle>) -> Result<(Vec<u32>, Vec<u32>), DeviceError> {
        let mut bufs = Vec::with_capacity(4);
        for words in [&l.params[..], &l.inp[..], &l.out[..], flags] {
            let bytes = bytes_of(words);
            let h = self.rt.create_buffer("storage", bytes.len() as u64).map_err(|_| self.fault())?;
            made.push(h);
            self.rt.write_buffer(h, 0, &bytes).map_err(|_| self.fault())?;
            bufs.push(h);
        }
        let binds: Vec<(u32, u32, Handle)> = bufs.iter().enumerate().map(|(j, h)| (0, j as u32, *h)).collect();
        self.rt.dispatch(p, &binds, [l.groups[0], l.groups[1], 1]).map_err(|_| self.fault())?;
        let out = self.rt.read_buffer(bufs[2], 0, 4 * l.out.len() as u64).map_err(|_| self.fault())?;
        let fl = self.rt.read_buffer(bufs[3], 0, 4 * flags.len() as u64).map_err(|_| self.fault())?;
        Ok((words_of(&out), words_of(&fl)))
    }
}

fn bytes_of(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn words_of(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

impl Device for GpuDevice {
    fn key(&self) -> String {
        key_of(&self.info)
    }

    fn admitted(&self) -> Admitted {
        self.admitted
    }

    fn run(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError> {
        if !self.admitted.admits(k.width) {
            return Err(DeviceError::Unsupported);
        }
        self.launch(k, deadline)
    }
}
