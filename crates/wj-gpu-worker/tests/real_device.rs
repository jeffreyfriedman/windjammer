//! The real device (feature `wgpu`, design phase P3). Every test here needs a hardware adapter: without one it prints
//! `SKIPPED: <reason>` and returns, so a machine without a GPU (the Mac sandbox, where Metal gives no device; a CI
//! runner) proves only that this builds. A pass here is a real-device pass only when no SKIPPED line was printed:
//! `scripts/verify-gpu-real-device.sh` counts them.
//!
//! What a real device must show: the contract probe admits f32 (and f64 when the adapter has native 64-bit floats),
//! and every kernel's unflagged lanes equal the CPU's bit for bit, with plain kernels flagging nothing.
#![cfg(feature = "wgpu")]

use std::time::{Duration, Instant};
use wj_gpu_worker::device::Device;
use wj_gpu_worker::gpu::GpuDevice;
use wj_gpu_worker::kir::{self, Buf, CmpOp, Data, EvalMode, FOp, Kernel, Op, Uni, Width};

/// The test harness's device: the hardware adapter, else (the test-only feature `software-adapter-for-tests`, which
/// this crate's test targets always enable) a software one: lavapipe on Linux, WARP on Windows. macOS has none.
fn open_device() -> Result<GpuDevice, String> {
    // `WJ_GPU_REQUIRE_DEVICE=1` (`verify-gpu-real-device.sh --require-hardware`; `--require-gpu` leaves it unset): hardware only, and a missing adapter fails
    if require_device() {
        return GpuDevice::open();
    }
    #[cfg(feature = "software-adapter-for-tests")]
    return GpuDevice::open_allowing_software();
    #[cfg(not(feature = "software-adapter-for-tests"))]
    GpuDevice::open()
}

/// Is a hardware device required (a skip is then a failure)?
fn require_device() -> bool {
    std::env::var_os("WJ_GPU_REQUIRE_DEVICE").is_some_and(|v| v == "1")
}

fn open(test: &str) -> Option<GpuDevice> {
    match open_device() {
        Ok(d) => {
            println!("{test}: {}\ndevice {}\n{}", d.adapter_line(), d.key(), d.probe_lines());
            Some(d)
        }
        Err(e) => {
            assert!(!require_device(), "{test}: WJ_GPU_REQUIRE_DEVICE=1 but there is no hardware GPU adapter ({e}): nothing was proved on a device");
            println!("SKIPPED: {test}: no GPU adapter ({e})");
            None
        }
    }
}

fn rw(w: Width, x: f64) -> f64 {
    match w {
        Width::F32 => x as f32 as f64,
        Width::F64 => x,
    }
}

fn bits(w: Width, x: f64) -> u64 {
    match w {
        Width::F32 => (x as f32).to_bits() as u64,
        Width::F64 => x.to_bits(),
    }
}

/// Run `k` on the device and on the CPU; every unflagged lane must agree bit for bit. Returns the flagged count.
fn agree(d: &mut GpuDevice, k: &Kernel, what: &str) -> usize {
    agree_with(d, k, what, false)
}

/// `agree`, optionally past the contract probe (`without_admission`): the launch geometry of a width the adapter's
/// probe rejected can still be checked, because every lane is compared with the CPU's.
fn agree_with(d: &mut GpuDevice, k: &Kernel, what: &str, without_admission: bool) -> usize {
    kir::validate(k, &wj_gpu_worker::caps::Caps { max_lanes: u64::MAX, max_elems: u64::MAX, ..Default::default() }).expect("valid");
    let dl = Instant::now() + Duration::from_secs(20);
    let got = if without_admission { d.run_without_admission(k, dl) } else { d.run(k, dl) }.unwrap_or_else(|e| panic!("{what}: the device failed: {e:?}"));
    let mut want = kir::outputs(k);
    let mut s = kir::scratch();
    for l in 0..k.n {
        kir::eval_lane(k, l, &mut want, EvalMode::default(), &mut s);
    }
    let lo = k.lo as usize;
    let written: Vec<&Vec<f64>> = k.bufs.iter().zip(&want).filter(|(b, _)| b.written).map(|(_, v)| v).collect();
    let flagged: std::collections::HashSet<u32> = got.flags.iter().copied().collect();
    for (o, w) in got.outs.iter().zip(written) {
        for l in 0..k.n as usize {
            if !flagged.contains(&(l as u32)) {
                assert_eq!(bits(k.width, o[l]), bits(k.width, w[lo + l]), "{what}: lane {l}: device {:e}, CPU {:e}", o[l], w[lo + l]);
            }
        }
    }
    flagged.len()
}

/// `y = a * x + y` over `n` lanes from `lo`, plus a division, a root, rounding and a compare-select per lane.
fn mixed(w: Width, lo: i64, n: u32) -> Kernel {
    let len = (lo as usize) + n as usize + 1;
    let x: Vec<f64> = (0..len).map(|i| rw(w, 0.75 + (i % 1000) as f64 * 0.0137)).collect();
    let y: Vec<f64> = (0..len).map(|i| rw(w, 1.5 - (i % 777) as f64 * 0.0021)).collect();
    let ops = vec![
        Op::UniF(0),                          // 0 a
        Op::Load(0, 0),                       // 1 x[i]
        Op::Load(0, 1),                       // 2 x[i+1]
        Op::Load(1, 0),                       // 3 y[i]
        Op::F(FOp::Mul, 0, Some(1)),          // 4 a*x
        Op::F(FOp::Add, 4, Some(3)),          // 5 a*x + y
        Op::F(FOp::Div, 5, Some(2)),          // 6 / x[i+1]
        Op::F(FOp::Sqrt, 6, None),            // 7
        Op::F(FOp::Round, 7, None),           // 8
        Op::Cmp(CmpOp::Lt, 7, 8),             // 9
        Op::F(FOp::Floor, 5, None),           // 10
        Op::Select(9, 10, 7),                 // 11
        Op::Lane(0),                          // 12 i as float
        Op::ConstF(1.0 / 1024.0),             // 13
        Op::F(FOp::Mul, 12, Some(13)),        // 14
        Op::F(FOp::Sub, 11, Some(14)),        // 15
        Op::Counter(0),                       // 16
        Op::Len(0),                           // 17
        Op::Cmp(CmpOp::Lt, 16, 17),           // 18 always true
        Op::Select(18, 15, 5),                // 19
        Op::Store(1, 19),
    ];
    Kernel {
        width: w,
        lo,
        n,
        bufs: vec![Buf { data: Data::Float(x), written: false }, Buf { data: Data::Float(y), written: true }],
        unis: vec![Uni::F(rw(w, 2.5))],
        ops,
    }
}

fn widths(d: &GpuDevice, test: &str) -> Vec<Width> {
    let a = d.admitted();
    let mut v = Vec::new();
    if a.f32 {
        v.push(Width::F32);
    }
    if a.f64 {
        v.push(Width::F64);
    } else if !d.info().native_f64 {
        println!("SKIPPED: {test} at f64: the adapter has no native 64-bit floats (f64 stays on the CPU by design)");
    }
    v
}

/// A hardware adapter must pass the contract probe at f32 (and f64 when it has native 64-bit floats). A software
/// adapter may be rejected, but only for what the probe is for: a lane that differs from the CPU's (a kernel that fails
/// to run would be a harness fault), and the rejection must be recorded as the reason the width stays on the CPU.
/// llvmpipe is the known case: it gives -0.0 for `-0.0 + 0.0` (IEEE 754-2019 6.3: the sum of opposite-signed zeros is
/// +0 in every rounding direction except toward negative; the CPU's answer is +0), because LLVM may fold `x + 0` to `x`
/// only when signed zeros are ignored. A device that does that is not bit-exact, and the probe is right to refuse it.
#[test]
fn the_contract_probe_admits_f32_and_native_f64() {
    let Some(d) = open("the_contract_probe_admits_f32_and_native_f64") else { return };
    let mut reports = vec![("f32", d.admitted().f32, Some(&d.f32_probe))];
    if d.info().native_f64 {
        reports.push(("f64", d.admitted().f64, d.f64_probe.as_ref()));
    }
    for (name, admitted, report) in reports {
        if admitted {
            continue;
        }
        let r = report.expect("a probed width has a report");
        assert!(d.is_software(), "{name} not admitted on the hardware adapter {}:\n{}", d.key(), d.probe_lines());
        assert!(r.mismatches > 0 && r.errors == 0, "{name}: a software adapter may be rejected only for a result that differs from the CPU's, not an error:\n{}", d.probe_lines());
        println!("{name}: rejected, as the contract requires, on the software adapter {}: {r}", d.key());
    }
}

#[test]
fn plain_kernels_match_the_cpu_bit_for_bit_and_flag_nothing() {
    let Some(mut d) = open("plain_kernels_match_the_cpu_bit_for_bit_and_flag_nothing") else { return };
    for w in widths(&d, "plain_kernels") {
        for (lo, n) in [(0, 1), (0, 63), (5, 64), (3, 65), (0, 100_000), (17, 1 << 20)] {
            let flagged = agree(&mut d, &mixed(w, lo, n), &format!("mixed {w:?} lo={lo} n={n}"));
            assert_eq!(flagged, 0, "{w:?} lo={lo} n={n}: a plain kernel flagged lanes");
        }
    }
}

#[test]
fn a_launch_past_65535_workgroups_covers_every_lane() {
    let Some(mut d) = open("a_launch_past_65535_workgroups_covers_every_lane") else { return };
    let n = 65536 * 64 + 77;
    // an adapter whose probe rejected f32 (llvmpipe) refuses `run`; the geometry is checked past the probe, lane by lane
    let past_probe = !d.admitted().f32;
    let flagged = agree_with(&mut d, &mixed(Width::F32, 0, n), "2D dispatch", past_probe);
    assert_eq!(flagged, 0);
}

#[test]
fn edge_values_are_exact_or_flagged() {
    let Some(mut d) = open("edge_values_are_exact_or_flagged") else { return };
    for w in widths(&d, "edge_values") {
        for c in wj_gpu_worker::probe::corpus(w) {
            agree(&mut d, &c.kernel, c.what);
        }
        // random bit patterns through every binary op: all exact or flagged, never wrong
        let mut g = 0x9e3779b97f4a7c15u64;
        let mut next = || {
            g ^= g << 13;
            g ^= g >> 7;
            g ^= g << 17;
            g
        };
        let n = 50_000usize;
        let gen = |r: u64| match w {
            Width::F32 => f32::from_bits(r as u32) as f64,
            Width::F64 => f64::from_bits(r),
        };
        let x: Vec<f64> = (0..n).map(|_| gen(next())).collect();
        let y: Vec<f64> = (0..n).map(|_| gen(next())).collect();
        for f in [FOp::Add, FOp::Sub, FOp::Mul, FOp::Div, FOp::Min, FOp::Max, FOp::Copysign, FOp::Sqrt, FOp::Floor, FOp::Ceil, FOp::Trunc, FOp::Round] {
            let k = Kernel {
                width: w,
                lo: 0,
                n: n as u32,
                bufs: vec![Buf { data: Data::Float(x.clone()), written: false }, Buf { data: Data::Float(y.clone()), written: false }, Buf { data: Data::Float(vec![0.0; n]), written: true }],
                unis: vec![],
                ops: vec![Op::Load(0, 0), Op::Load(1, 0), Op::F(f, 0, if f.binary() { Some(1) } else { None }), Op::Store(2, 2)],
            };
            let flagged = agree(&mut d, &k, &format!("random {f:?} {w:?}"));
            println!("random {f:?} {w:?}: {flagged} of {n} lanes flagged");
        }
    }
}

#[test]
fn the_worker_serves_the_real_device_end_to_end() {
    use wj_gpu_worker::client;
    use wj_gpu_worker::proto::{Job, Reply};
    use wj_gpu_worker::worker::Handle;
    let Some(d) = open("the_worker_serves_the_real_device_end_to_end") else { return };
    let ws = widths(&d, "worker_end_to_end");
    let dir = tempfile_dir();
    let root = std::fs::canonicalize(&dir).unwrap().join("spool");
    let h = Handle::spawn(&root, Box::new(d), wj_gpu_worker::caps::Caps::default()).unwrap();
    let mut c = client::connect(&root).expect("connect");
    for w in ws {
        assert!(c.admits(w));
        let k = mixed(w, 3, 10_000);
        match c.submit(&Job { deadline_ms: 20_000, kernel: k.clone() }).expect("transport") {
            Reply::Ok { flagged: 0, outs, .. } => {
                let mut want = kir::outputs(&k);
                let mut s = kir::scratch();
                for l in 0..k.n {
                    kir::eval_lane(&k, l, &mut want, EvalMode::default(), &mut s);
                }
                for (l, v) in outs[0].iter().enumerate() {
                    assert_eq!(bits(w, *v), bits(w, want[1][3 + l]), "{w:?} lane {l}");
                }
            }
            other => panic!("{w:?}: {other:?}"),
        }
    }
    drop(c);
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fresh directory under the system temp dir (no dev-dependency).
fn tempfile_dir() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let p = std::env::temp_dir().join(format!("wj-gpu-real-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// A non-test entry point refuses a software adapter: where only a software adapter exists (lavapipe, WARP), `open()` (the
/// one `serve` uses) says so, and a `serve` run says why and exits 3. Where a hardware adapter exists, `open()` is
/// hardware. (The worker binary here is a test build, so this also proves `serve` ignores the test feature.)
#[test]
fn the_production_open_never_returns_a_software_adapter() {
    match GpuDevice::open() {
        Ok(d) => {
            println!("{}", d.adapter_line());
            assert!(!d.is_software(), "open() returned a software adapter: {}", d.adapter_line());
            return;
        }
        Err(e) => assert!(!e.is_empty()),
    }
    assert!(!require_device(), "WJ_GPU_REQUIRE_DEVICE=1 but there is no hardware GPU adapter: nothing was proved on a device");
    let Ok(sw) = GpuDevice::open_allowing_software() else {
        println!("SKIPPED: the_production_open_never_returns_a_software_adapter: no adapter of any kind on this machine");
        return;
    };
    println!("{}", sw.adapter_line());
    assert!(sw.is_software());
    let err = GpuDevice::open().err().expect("open() must refuse");
    assert!(err.contains("refusing software adapter"), "{err}");
    {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_wj-gpu-worker"));
        cmd.arg("serve");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("DYLD_") {
                cmd.env_remove(k);
            }
        }
        let o = cmd.output().unwrap();
        assert_eq!(o.status.code(), Some(3), "serve on a software-only machine: {}", String::from_utf8_lossy(&o.stderr));
    }
}

/// Without a hardware adapter, `serve` says why and exits 3 before touching the spool (so `wj run --gpu` runs every
/// loop on the CPU), and `adapters` lists what it saw and picks none. With one, this is the other machines' test.
#[test]
fn without_a_device_serve_refuses_and_adapters_picks_none() {
    if let Ok(d) = open_device() {
        println!("NOT APPLICABLE: without_a_device_serve_refuses: this machine has a device ({}); the no-device path is proved where there is none", d.key());
        return;
    }
    let exe = env!("CARGO_BIN_EXE_wj-gpu-worker");
    // `serve` refuses any DYLD_* variable (cargo sets DYLD_FALLBACK_LIBRARY_PATH on macOS): start it without them.
    {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("serve");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("DYLD_") {
                cmd.env_remove(k);
            }
        }
        let o = cmd.output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(3), "serve without a device: {err}");
        assert!(err.contains("no GPU device"), "serve without a device says why: {err}");
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("adapters");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("DYLD_") {
            cmd.env_remove(k);
        }
    }
    let o = cmd.output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(3), "adapters without a device: {out}");
    assert!(out.contains("picked: none"), "{out}");
    println!("no device: serve exits 3 and says why; adapters:\n{out}");
}

/// Params of 10 words (not a multiple of 4): the last word is read right on a real device, bit for bit with the CPU.
#[test]
fn params_of_ten_words_read_their_last_word_on_the_device() {
    let Some(mut d) = open("params_of_ten_words_read_their_last_word_on_the_device") else { return };
    let hi = 5i64 << 32 | 3;
    let mk = |w| Kernel {
        width: w,
        lo: 0,
        n: 8,
        bufs: vec![Buf { data: Data::Float(vec![0.0; 9]), written: true }],
        unis: vec![Uni::I(hi)],
        ops: vec![Op::UniI(0), Op::ConstI(hi), Op::Cmp(CmpOp::Eq, 0, 1), Op::ConstF(1.0), Op::ConstF(7.0), Op::Select(2, 3, 4), Op::Store(0, 5)],
    };
    for w in widths(&d, "ten_word_params") {
        let k = mk(w);
        assert_eq!(agree(&mut d, &k, "ten-word params"), 0);
        let got = d.run(&k, Instant::now() + Duration::from_secs(20)).unwrap();
        assert_eq!(got.outs[0], vec![1.0; 8], "{w:?}: the last params word was misread");
    }
}

/// An adapter that allows only 2 storage buffers (a fake limit): the kernel takes the CPU, with a reason, and the
/// answer is the CPU's, bit for bit.
#[test]
fn a_fake_limit_of_two_storage_buffers_takes_the_cpu_path_and_stays_correct() {
    let Some(mut d) = open("a_fake_limit_of_two_storage_buffers_takes_the_cpu_path_and_stays_correct") else { return };
    d.set_limits(wj_gpu::ComputeLimits { max_storage_buffers_per_shader_stage: 2, ..d_limits() });
    // every width the adapter can lower, admitted or not: the binding limit is named whatever the probe said
    let all: Vec<Width> = [Width::F32, Width::F64].into_iter().filter(|w| *w == Width::F32 || d.info().native_f64).collect();
    for w in all {
        let k = mixed(w, 3, 1000);
        let dl = Instant::now() + Duration::from_secs(20);
        assert_eq!(d.run(&k, dl).unwrap_err(), wj_gpu_worker::device::DeviceError::Unsupported);
        let got = d.run_or_cpu(&k, dl).expect("cpu path");
        let mut want = kir::outputs(&k);
        let mut s = kir::scratch();
        for l in 0..k.n {
            kir::eval_lane(&k, l, &mut want, EvalMode::default(), &mut s);
        }
        for (l, v) in got.outs[0].iter().enumerate() {
            assert_eq!(bits(w, *v), bits(w, want[1][3 + l]), "{w:?} lane {l}");
        }
    }
    assert!(d.fallback_reasons().iter().any(|r| r.contains("storage buffers, adapter allows 2")), "{:?}", d.fallback_reasons());
}

/// params wider than the uniform binding limit (fake): CPU fallback, not a pipeline error.
#[test]
fn a_fake_uniform_limit_below_the_params_size_takes_the_cpu_path() {
    let Some(mut d) = open("a_fake_uniform_limit_below_the_params_size_takes_the_cpu_path") else { return };
    d.set_limits(wj_gpu::ComputeLimits { max_uniform_buffer_binding_size: 16, ..d_limits() });
    let all: Vec<Width> = [Width::F32, Width::F64].into_iter().filter(|w| *w == Width::F32 || d.info().native_f64).collect();
    for w in all {
        let k = mixed(w, 0, 100);
        let dl = Instant::now() + Duration::from_secs(20);
        assert_eq!(d.run(&k, dl).unwrap_err(), wj_gpu_worker::device::DeviceError::Unsupported);
        assert!(d.run_or_cpu(&k, dl).is_ok());
    }
    assert!(d.fallback_reasons().iter().any(|r| r.contains("uniform, adapter allows 16")), "{:?}", d.fallback_reasons());
}

fn d_limits() -> wj_gpu::ComputeLimits {
    wj_gpu::ComputeLimits::default()
}
