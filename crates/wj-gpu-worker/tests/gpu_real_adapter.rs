//! Proof that the GPU tests ran on real hardware (task t-246977). The fake-device tests never touch an adapter, so a
//! green `cargo test gpu` says nothing about a GPU. This target does three things:
//!
//! 1. requests a real wgpu adapter and device (the same wgpu 29 / `WGPU_BACKEND` steering `wj_gpu` uses) and prints
//!    exactly one line `GPU-ADAPTER: name=.. backend=.. device_type=.. driver=..` from `adapter.get_info()`
//!    (`GPU-ADAPTER: none` when there is no hardware adapter); a logger is initialized so `RUST_LOG=wgpu_core=info,
//!    wgpu_hal=info` works for this target;
//! 2. runs one tiny compute dispatch (saxpy at f32) through the worker's own path: a real-wgpu `Device` served by
//!    `worker::Handle::spawn`, a `client::connect` + `submit` over the spool, and compares the lanes with the kernel
//!    IR's CPU reference (`kir::eval_lane`);
//! 3. enforces the hardware gate: `WJ_REQUIRE_GPU=1` and no adapter, or only a software adapter (llvmpipe, lavapipe,
//!    SwiftShader, WARP, device type Cpu), FAILS with a clear message. Without the variable and without an adapter it
//!    prints `GPU-ADAPTER: none` and `SKIPPED` and returns (libtest has no skip, so this is the one case that shows
//!    as `ok`; the printed lines are the evidence, and a run without a `GPU-ADAPTER: name=` line is not a GPU run).
//!
//! Run (any machine with a GPU): `cargo test -p wj-gpu-worker --test gpu_real_adapter -- --nocapture --test-threads=1`
//! Colab T4: `WJ_REQUIRE_GPU=1 WGPU_BACKEND=vulkan RUST_LOG=wgpu_core=info,wgpu_hal=info cargo test --release
//! -p wj-gpu-worker --test gpu_real_adapter gpu_real_adapter -- --nocapture --test-threads=1`
//! The decision logic (`decide`) has its own fixtures (llvmpipe, none) so the gate is tested without hardware;
//! Mutation check: plant `is_software` returning false, or let `decide` skip when `require` is set, and the
//! `gpu_real_adapter_gate_*` tests go red.
#![cfg(unix)]
#![recursion_limit = "256"]

use std::borrow::Cow;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use wj_gpu_worker::caps::Caps;
use wj_gpu_worker::client;
use wj_gpu_worker::kir::{self, Buf, Data, FOp, Kernel, Op, Uni, Width};
use wj_gpu_worker::proto::{Job, Reply, Request};
use wj_gpu_worker::worker::{Admitted, Device, DeviceError, Handle, Output};

// ---------------------------------------------------------------- the hardware gate (pure, tested with fixtures)

#[derive(Clone, Debug)]
struct Info {
    name: String,
    backend: String,
    device_type: String,
    driver: String,
}

const SOFTWARE_MARKERS: [&str; 6] = ["llvmpipe", "lavapipe", "swiftshader", "warp", "microsoft basic render driver", "software"];

/// A CPU adapter or a known software rasterizer.
fn is_software(i: &Info) -> bool {
    if i.device_type.eq_ignore_ascii_case("cpu") {
        return true;
    }
    let (n, d) = (i.name.to_lowercase(), i.driver.to_lowercase());
    SOFTWARE_MARKERS.iter().any(|m| n.contains(m) || d.contains(m))
}

#[derive(Debug, PartialEq)]
enum Verdict {
    /// Run on adapter `idx` (the best hardware adapter).
    Run(usize),
    /// No hardware adapter and the run is not required to have one: print `GPU-ADAPTER: none`, skip loudly.
    Skip,
    /// The run required a GPU and none (or only software) exists.
    Fail(String),
}

fn decide(infos: &[Info], require: bool) -> Verdict {
    let rank = |i: &Info| match i.device_type.as_str() {
        "DiscreteGpu" => 0,
        "IntegratedGpu" => 1,
        _ => 2,
    };
    let best = infos.iter().enumerate().filter(|(_, i)| !is_software(i)).min_by_key(|(_, i)| rank(i)).map(|(k, _)| k);
    match (best, require) {
        (Some(k), _) => Verdict::Run(k),
        (None, false) => Verdict::Skip,
        (None, true) => {
            let seen: Vec<String> = infos.iter().map(|i| format!("{} ({}, {}, {})", i.name, i.backend, i.device_type, i.driver)).collect();
            Verdict::Fail(format!(
                "WJ_REQUIRE_GPU=1 but no hardware GPU adapter was found; adapters seen: [{}]. Software adapters (llvmpipe, lavapipe, SwiftShader, WARP) do not count.",
                seen.join("; ")
            ))
        }
    }
}

fn info_of(a: &wgpu::AdapterInfo) -> Info {
    Info {
        name: a.name.clone(),
        backend: format!("{:?}", a.backend).to_lowercase(),
        device_type: format!("{:?}", a.device_type),
        driver: format!("{} {}", a.driver, a.driver_info).trim().to_string(),
    }
}

fn line(i: &Info) -> String {
    format!("GPU-ADAPTER: name={} backend={} device_type={} driver={}", i.name, i.backend, i.device_type, i.driver)
}

fn fixture(name: &str, device_type: &str, driver: &str) -> Info {
    Info { name: name.into(), backend: "vulkan".into(), device_type: device_type.into(), driver: driver.into() }
}

#[test]
fn gpu_real_adapter_gate_refuses_software_and_none_when_required() {
    let llvmpipe = fixture("llvmpipe (LLVM 15.0.7, 256 bits)", "Cpu", "llvmpipe Mesa 23.2");
    let lavapipe = fixture("Some Vulkan", "Other", "lavapipe");
    let swift = fixture("SwiftShader Device", "Cpu", "SwiftShader driver");
    for sw in [&llvmpipe, &lavapipe, &swift] {
        assert!(is_software(sw), "{sw:?} must count as software");
        assert!(matches!(decide(std::slice::from_ref(sw), true), Verdict::Fail(m) if m.contains("WJ_REQUIRE_GPU=1")), "{sw:?} with the gate on must fail");
        assert_eq!(decide(std::slice::from_ref(sw), false), Verdict::Skip);
    }
    assert!(matches!(decide(&[], true), Verdict::Fail(_)), "no adapter with the gate on must fail");
    assert_eq!(decide(&[], false), Verdict::Skip, "no adapter without the gate skips");
}

#[test]
fn gpu_real_adapter_gate_prefers_discrete_hardware_over_software() {
    let t4 = fixture("Tesla T4", "DiscreteGpu", "NVIDIA 550");
    let igpu = fixture("Apple M2", "IntegratedGpu", "metal");
    let llvmpipe = fixture("llvmpipe", "Cpu", "llvmpipe");
    assert_eq!(decide(&[llvmpipe.clone(), igpu.clone(), t4.clone()], true), Verdict::Run(2));
    assert_eq!(decide(&[llvmpipe, igpu], true), Verdict::Run(1));
    assert!(!is_software(&t4));
}

// ---------------------------------------------------------------- a real wgpu device behind the worker's trait

struct WgpuDevice {
    key: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn f32c(x: f64) -> String {
    format!("bitcast<f32>({}u)", (x as f32).to_bits())
}

/// WGSL for the supported f32 subset (loads, constants, uniforms, + - * /, neg, abs, sqrt, min, max, stores).
fn wgsl(k: &Kernel) -> Result<String, DeviceError> {
    if k.width != Width::F32 || k.bufs.len() > 8 || k.bufs.iter().any(|b| matches!(b.data, Data::Int(_))) {
        return Err(DeviceError::Lost);
    }
    let mut s = String::new();
    for i in 0..k.bufs.len() {
        s += &format!("@group(0) @binding({i}) var<storage, read_write> b{i}: array<f32>;\n");
    }
    s += "@compute @workgroup_size(64)\nfn main(@builtin(global_invocation_id) g: vec3<u32>) {\n";
    s += &format!("  if (g.x >= {}u) {{ return; }}\n  let i = i32(g.x) + {};\n", k.n, k.lo);
    for (n, op) in k.ops.iter().enumerate() {
        let e = match *op {
            Op::Load(b, off) => format!("b{b}[u32(i + {off})]"),
            Op::UniF(u) => match k.unis.get(u as usize) {
                Some(Uni::F(x)) => f32c(*x),
                _ => return Err(DeviceError::Lost),
            },
            Op::ConstF(x) => f32c(x),
            Op::F(f, a, b) => match (f, b) {
                (FOp::Add, Some(b)) => format!("v{a} + v{b}"),
                (FOp::Sub, Some(b)) => format!("v{a} - v{b}"),
                (FOp::Mul, Some(b)) => format!("v{a} * v{b}"),
                (FOp::Div, Some(b)) => format!("v{a} / v{b}"),
                (FOp::Min, Some(b)) => format!("min(v{a}, v{b})"),
                (FOp::Max, Some(b)) => format!("max(v{a}, v{b})"),
                (FOp::Neg, None) => format!("-v{a}"),
                (FOp::Abs, None) => format!("abs(v{a})"),
                (FOp::Sqrt, None) => format!("sqrt(v{a})"),
                _ => return Err(DeviceError::Lost),
            },
            Op::Store(b, v) => {
                s += &format!("  b{b}[u32(i)] = v{v};\n");
                continue;
            }
            _ => return Err(DeviceError::Lost),
        };
        s += &format!("  let v{n} = {e};\n");
    }
    s += "}\n";
    Ok(s)
}

impl Device for WgpuDevice {
    fn key(&self) -> String {
        self.key.clone()
    }
    fn admitted(&self) -> Admitted {
        // the saxpy probe is checked by the test itself against the CPU; f64 is not lowered here
        Admitted { f32: true, f64: false }
    }
    // this probe device keeps no resident buffers: a job that asks for one is out of memory
    fn store(&mut self, _slot: u64, _width: Width, _data: Data) -> Result<(), DeviceError> {
        Err(DeviceError::OutOfMemory)
    }
    fn free(&mut self, _slot: u64) {}
    fn load(&mut self, _slot: u64, _lo: u64, _n: u64) -> Result<Data, DeviceError> {
        Err(DeviceError::OutOfMemory)
    }
    fn reset(&mut self) {}
    fn epoch(&self) -> u64 {
        0
    }
    fn run(&mut self, k: &Kernel, _deadline: Instant) -> Result<Output, DeviceError> {
        let src = wgsl(k)?;
        let (dev, q) = (&self.device, &self.queue);
        let module = dev.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("gpu_real_adapter"), source: wgpu::ShaderSource::Wgsl(Cow::Owned(src)) });
        let pipeline = dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gpu_real_adapter"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        let mut bufs = Vec::new();
        for b in &k.bufs {
            let Data::Float(v) = &b.data else { return Err(DeviceError::Lost) };
            let bytes: Vec<u8> = v.iter().flat_map(|x| (*x as f32).to_le_bytes()).collect();
            let size = (bytes.len() as u64).max(4);
            let buf = dev.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
            q.write_buffer(&buf, 0, &bytes);
            bufs.push(buf);
        }
        let layout = pipeline.get_bind_group_layout(0);
        let entries: Vec<wgpu::BindGroupEntry> = bufs.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
        let group = dev.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &layout, entries: &entries });
        let mut enc = dev.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(k.n.div_ceil(64), 1, 1);
        }
        let mut reads = Vec::new();
        for (b, buf) in k.bufs.iter().zip(&bufs) {
            if b.written {
                let size = buf.size();
                let rb = dev.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
                enc.copy_buffer_to_buffer(buf, 0, &rb, 0, size);
                reads.push(rb);
            }
        }
        q.submit(Some(enc.finish()));
        let mut outs = Vec::new();
        for rb in &reads {
            let (tx, rx) = std::sync::mpsc::channel();
            rb.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            dev.poll(wgpu::PollType::wait_indefinitely()).map_err(|_| DeviceError::Lost)?;
            rx.recv().map_err(|_| DeviceError::Lost)?.map_err(|_| DeviceError::Lost)?;
            let data = rb.slice(..).get_mapped_range();
            let all: Vec<f64> = data.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c) as f64).collect();
            drop(data);
            rb.unmap();
            let lo = k.lo as usize;
            outs.push(all[lo..lo + k.n as usize].to_vec());
        }
        Ok(Output { outs, flags: Vec::new() })
    }
}

// ---------------------------------------------------------------- the test

fn spool() -> PathBuf {
    let base = std::fs::canonicalize(std::env::temp_dir()).expect("temp dir");
    let p = base.join(format!("wjgra-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()));
    // private whatever the umask: the worker refuses a spool others can write
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&p).expect("spool");
    p
}

fn saxpy(n: usize) -> Job {
    let r = |x: f64| x as f32 as f64;
    Job::run(
        20_000,
        Kernel {
            width: Width::F32,
            lo: 0,
            n: n as u32,
            bufs: vec![
                Buf { data: Data::Float((0..n).map(|i| r(i as f64 * 0.1)).collect()), written: false },
                Buf { data: Data::Float((0..n).map(|i| r(1.0 / (i as f64 + 3.0))).collect()), written: true },
            ],
            unis: vec![Uni::F(r(2.5))],
            ops: vec![Op::UniF(0), Op::Load(0, 0), Op::F(FOp::Mul, 0, Some(1)), Op::Load(1, 0), Op::F(FOp::Add, 2, Some(3)), Op::Store(1, 4)],
        },
    )
}

fn reference(j: &Job) -> Vec<f64> {
    let Request::Run { kernel: k, .. } = &j.request else { panic!("a run") };
    let mut out = kir::outputs(k);
    let mut s = kir::scratch();
    for l in 0..k.n {
        kir::eval_lane(k, l, &mut out, kir::EvalMode::default(), &mut s);
    }
    out[1][k.lo as usize..k.lo as usize + k.n as usize].to_vec()
}

#[test]
fn gpu_real_adapter_dispatch_matches_cpu_through_the_worker() {
    let _ = env_logger::builder().is_test(false).try_init();
    let require = std::env::var("WJ_REQUIRE_GPU").map(|v| v == "1").unwrap_or(false);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::PRIMARY));
    let infos: Vec<Info> = adapters.iter().map(|a| info_of(&a.get_info())).collect();
    let idx = match decide(&infos, require) {
        Verdict::Run(i) => i,
        Verdict::Skip => {
            println!("GPU-ADAPTER: none");
            eprintln!("gpu_real_adapter: SKIPPED (no hardware adapter; WJ_REQUIRE_GPU=1 would make this a failure; adapters seen: {infos:?})");
            return;
        }
        Verdict::Fail(m) => {
            println!("GPU-ADAPTER: none");
            panic!("{m}");
        }
    };
    println!("{}", line(&infos[idx]));
    let adapter = adapters.into_iter().nth(idx).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("request_device on the chosen hardware adapter");
    let key = format!("{}-{}", infos[idx].backend, infos[idx].name).replace(['\n', '='], "_");
    let root = spool();
    let worker = Handle::spawn(&root, Box::new(WgpuDevice { key, device, queue }), Caps::default()).expect("the worker serves the real device");
    let mut c = client::connect(&root).expect("connect to the worker");
    assert!(c.admits(Width::F32));
    let t = Instant::now();
    let job = saxpy(4096);
    let got = match c.submit(&job).expect("the worker answers") {
        Reply::Ok { outs, flagged: 0, .. } => outs.into_iter().next().expect("one written buffer"),
        other => panic!("expected a clean device result, got {other:?}"),
    };
    let want = reference(&job);
    assert_eq!(got.len(), want.len());
    let mut worst = 0.0f64;
    for (g, w) in got.iter().zip(&want) {
        let err = (g - w).abs() / w.abs().max(1.0);
        worst = worst.max(err);
        assert!(err <= 2e-6, "device lane {g} vs CPU {w}: relative error {err} (mul+add may fuse on a GPU; more than 2e-6 is a wrong result)");
    }
    assert!(got.iter().any(|x| *x != 0.0), "an all-zero readback is not a dispatch");
    eprintln!("gpu_real_adapter: {} lanes through the worker in {:?}, worst relative error vs CPU {worst:e}", got.len(), t.elapsed().min(Duration::from_secs(9999)));
    drop(c);
    let _ = worker.stop();
    let _ = std::fs::remove_dir_all(&root);
}
