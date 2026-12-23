//! One launch of a lowered kernel on a `wj_gpu::Device`.

use super::{check, default_flag_cap, float_bytes, grid, meta_words, wgsl, DeviceLimits, Refused};
use crate::kir::{Data, Kernel, Native, Width};

/// What one launch produced: the written buffers' lanes `lo..lo+n` in buffer order (as `Output::outs`),
/// how many lanes were flagged, and the flagged lanes the list could hold (0-based, sorted).
#[derive(Clone, Debug)]
pub struct Lowered {
    pub outs: Vec<Vec<f64>>,
    pub flagged: u32,
    pub flags: Vec<u32>,
}

impl DeviceLimits {
    pub fn of(d: &wj_gpu::Device) -> DeviceLimits {
        let c = d.caps();
        DeviceLimits {
            shader_f64: c.shader_f64,
            shader_int64: c.shader_int64,
            max_storage_buffers_per_shader_stage: c.max_storage_buffers_per_shader_stage,
            max_storage_buffer_binding_size: c.max_storage_buffer_binding_size,
        }
    }
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn words(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// The buffer's elements as words in the shader's layout.
fn encode(k: &Kernel, data: &Data) -> Vec<u32> {
    let split = |v: u64| [v as u32, (v >> 32) as u32];
    match (data, k.width) {
        (Data::Float(v), Width::F32) => v.iter().map(|x| (*x as f32).to_bits()).collect(),
        (Data::Float(v), Width::F64) => v.iter().flat_map(|x| split(x.to_bits())).collect(),
        (Data::Int(v), _) => v.iter().flat_map(|x| split(*x as u64)).collect(),
    }
}

/// Run a validated kernel. `flag_cap` defaults to `default_flag_cap(n)`. Every handle is released, on success or
/// failure.
pub fn run(
    dev: &mut wj_gpu::Device,
    k: &Kernel,
    flag_cap: Option<u32>,
) -> Result<Lowered, Refused> {
    run_over(dev, k, flag_cap, Native::Exact)
}

/// `run` with the helpers' native division replaced by the model of `native` (`wgsl::emit_over`), so a test can
/// prove the residual repair on a device whose own division is correctly rounded.
pub fn run_over(
    dev: &mut wj_gpu::Device,
    k: &Kernel,
    flag_cap: Option<u32>,
    native: Native,
) -> Result<Lowered, Refused> {
    let cap = flag_cap.unwrap_or_else(|| default_flag_cap(k.n));
    check(k, &DeviceLimits::of(dev), cap)?;
    let mut held: Vec<wj_gpu::Handle> = Vec::new();
    let r = launch(dev, k, cap, native, &mut held);
    for h in held.into_iter().rev() {
        let _ = dev.release(h);
    }
    r.map_err(Refused::Device)
}

fn launch(
    dev: &mut wj_gpu::Device,
    k: &Kernel,
    cap: u32,
    native: Native,
    held: &mut Vec<wj_gpu::Handle>,
) -> Result<Lowered, String> {
    let shader = wgsl::emit_over(k, native);
    let g = grid(k.n);
    let mut storage = |dev: &mut wj_gpu::Device, w: &[u32]| -> Result<wj_gpu::Handle, String> {
        let h = dev.create_buffer("storage", (w.len().max(1) * 4) as u64)?;
        held.push(h);
        if !w.is_empty() {
            dev.write_buffer(h, 0, &bytes(w))?;
        }
        Ok(h)
    };
    let meta = storage(dev, &meta_words(k, g[0], cap))?;
    let flags = storage(dev, &vec![0u32; 1 + cap as usize])?;
    let mut binds = vec![(0, 0, meta), (0, 1, flags)];
    let mut data = Vec::new();
    for (i, b) in shader.bindings.iter().enumerate() {
        let h = storage(dev, &encode(k, &k.bufs[*b as usize].data))?;
        binds.push((0, 2 + i as u32, h));
        data.push((*b, h));
    }
    let sh = dev.create_shader(&shader.source)?;
    held.push(sh);
    let pipe = dev.create_compute_pipeline(sh, "main")?;
    held.push(pipe);
    dev.dispatch(pipe, &binds, g)?;
    let fw = words(&dev.read_buffer(flags, 0, 4 * (1 + cap as u64))?);
    let flagged = fw[0];
    let mut listed: Vec<u32> = fw[1..1 + (flagged.min(cap) as usize)].to_vec();
    listed.sort_unstable();
    let mut outs = Vec::new();
    let each = float_bytes(k.width);
    let (lo, hi) = (k.lo as usize, k.lo as usize + k.n as usize);
    for (b, buf) in k.bufs.iter().enumerate() {
        if !buf.written {
            continue;
        }
        let Some(&(_, h)) = data.iter().find(|(d, _)| *d as usize == b) else {
            // Written but never loaded or stored: the lanes keep their input.
            if let Data::Float(v) = &buf.data {
                outs.push(v[lo..hi].to_vec());
            }
            continue;
        };
        let w = words(&dev.read_buffer(h, k.lo as u64 * each, k.n as u64 * each)?);
        outs.push(match k.width {
            Width::F32 => w.iter().map(|x| f32::from_bits(*x) as f64).collect(),
            Width::F64 => w
                .chunks_exact(2)
                .map(|p| f64::from_bits(p[0] as u64 | (p[1] as u64) << 32))
                .collect(),
        });
    }
    Ok(Lowered {
        outs,
        flagged,
        flags: listed,
    })
}
