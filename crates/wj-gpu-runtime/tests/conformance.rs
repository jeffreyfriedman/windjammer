//! Shared conformance suite: every case runs against the fake backend AND against real wgpu (when an adapter
//! exists). Real-adapter runs are named `real_*`; with `WJ_REQUIRE_GPU=1` a missing adapter fails them instead of
//! skipping. The cases use only the public `Device` API, so a behavior the fake has and the real backend lacks
//! (or the reverse) shows up as one side red.
mod common;
use common::*;
use wj_gpu::{Device, RenderPassSpec};

fn le(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn unaligned_buffer_ranges(d: &mut Device) {
    let b = d.create_buffer("storage", 10).unwrap();
    d.write_buffer(b, 0, &[0u8; 10]).unwrap();
    d.write_buffer(b, 3, &[1, 2, 3, 4, 5]).unwrap();
    assert_eq!(
        d.read_buffer(b, 0, 10).unwrap(),
        vec![0, 0, 0, 1, 2, 3, 4, 5, 0, 0]
    );
    assert_eq!(d.read_buffer(b, 5, 3).unwrap(), vec![3, 4, 5]);
    assert_eq!(d.read_buffer(b, 10, 0).unwrap(), Vec::<u8>::new());
    d.write_buffer(b, 8, &[9, 9]).unwrap();
    assert_eq!(d.read_buffer(b, 8, 2).unwrap(), vec![9, 9]);
}

fn compute_iota(d: &mut Device) {
    let s = d.create_shader(COMPUTE_WGSL).unwrap();
    let p = d.create_compute_pipeline(s, "iota_u32").unwrap();
    let b = d.create_buffer("storage", 256).unwrap();
    d.dispatch(p, &[(0, 0, b)], [1, 1, 1]).unwrap();
    assert_eq!(
        u32s(&d.read_buffer(b, 0, 256).unwrap()),
        (0..64).collect::<Vec<u32>>()
    );
}

fn double_four_elements(d: &mut Device) {
    let s = d.create_shader(GUARDED_WGSL).unwrap();
    let p = d.create_compute_pipeline(s, "double_guarded").unwrap();
    let b = d.create_buffer("storage", 16).unwrap();
    d.write_buffer(b, 0, &le(&[1, 2, 3, 4])).unwrap();
    d.dispatch(p, &[(0, 0, b)], [1, 1, 1]).unwrap();
    assert_eq!(u32s(&d.read_buffer(b, 0, 16).unwrap()), vec![2, 4, 6, 8]);
}

/// G3 shape: many elements, many workgroups, bit-equal to a CPU reference.
fn compute_golden_434k(d: &mut Device) {
    let n: u32 = 434_000;
    let input: Vec<u32> = (0..n)
        .map(|i| i.wrapping_mul(2_654_435_761).wrapping_add(1))
        .collect();
    let s = d.create_shader(GUARDED_WGSL).unwrap();
    let p = d.create_compute_pipeline(s, "double_guarded").unwrap();
    let b = d.create_buffer("storage", u64::from(n) * 4).unwrap();
    d.write_buffer(b, 0, &le(&input)).unwrap();
    d.dispatch(p, &[(0, 0, b)], [n.div_ceil(64), 1, 1]).unwrap();
    let got = u32s(&d.read_buffer(b, 0, u64::from(n) * 4).unwrap());
    let want: Vec<u32> = input.iter().map(|v| v.wrapping_mul(2)).collect();
    assert!(
        got == want,
        "the first differing element is {:?}",
        got.iter().zip(&want).position(|(a, b)| a != b)
    );
}

fn texture_padding_round_trips(d: &mut Device) {
    for (fmt, bpt, w, h) in [
        ("rgba8unorm", 4u32, 65u32, 7u32),
        ("r32uint", 4, 3, 5),
        ("rgba32float", 16, 17, 3),
        ("r32float", 4, 64, 2),
    ] {
        let t = d.create_texture(w, h, 1, fmt, false).unwrap();
        let want: Vec<u8> = (0..w * h * bpt).map(|i| (i * 7 % 251) as u8).collect();
        d.write_texture(t, 0, &want).unwrap();
        let got = d.read_texture(t, 0).unwrap();
        assert_eq!(got.len(), want.len(), "{} tight length", fmt);
        assert_eq!(got, want, "{}", fmt);
    }
    let t = d.create_texture(8, 8, 3, "rgba8unorm", false).unwrap();
    d.write_texture(t, 1, &[9u8; 64]).unwrap();
    assert_eq!(d.read_texture(t, 1).unwrap(), vec![9u8; 64]);
    assert_eq!(d.read_texture(t, 2).unwrap().len(), 2 * 2 * 4);
}

fn render_clear_with_depth(d: &mut Device) {
    // Clear values are k/255 so every channel is exactly representable in unorm8: the
    // float->unorm8 conversion is exact for them (WebGPU spec, unorm conversion; 0.5 would
    // be 127.5, where drivers may legally round to 127 or 128).
    const CLEAR: [f64; 4] = [1.0, 128.0 / 255.0, 0.0, 1.0];
    const WANT: [u8; 4] = [255, 128, 0, 255];
    let s = d.create_shader(RENDER_WGSL).unwrap();
    let p = d
        .create_render_pipeline(
            s,
            "vs_main",
            "fs_main",
            "float32x3",
            "rgba8unorm",
            "depth32float",
            "triangle-list",
            "back",
        )
        .unwrap();
    let color = d.create_texture(65, 3, 1, "rgba8unorm", true).unwrap();
    let depth = d.create_texture(65, 3, 1, "depth32float", true).unwrap();
    let vb = d.create_buffer("vertex", 36).unwrap();
    let ib = d.create_buffer("index", 12).unwrap();
    let spec = RenderPassSpec {
        pipeline: p,
        binds: &[],
        colors: &[(color, CLEAR)],
        depth: Some((depth, 1.0)),
        draws: &[(vb, ib, 3, 1)],
    };
    d.render(&spec).unwrap();
    let px = d.read_texture(color, 0).unwrap();
    assert_eq!(px.len(), 65 * 3 * 4);
    if let Some(i) = px.chunks(4).position(|c| c != WANT) {
        panic!(
            "clear color: first mismatching pixel index {} (x={}, y={}) is {:?}, want {:?}",
            i,
            i % 65,
            i / 65,
            &px[i * 4..i * 4 + 4],
            WANT
        );
    }
    let z = d.read_texture(depth, 0).unwrap();
    assert!(
        z.chunks(4)
            .all(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]) == 1.0),
        "clear depth"
    );
}

fn bad_input_is_an_error_not_a_panic(d: &mut Device) {
    assert!(d.create_shader("  ").is_err());
    assert!(d.create_shader("this is not wgsl {{{").is_err());
    let s = d.create_shader(COMPUTE_WGSL).unwrap();
    let e = d.create_compute_pipeline(s, "nope").unwrap_err();
    assert!(e.contains("nope"), "{}", e);
    let p = d.create_compute_pipeline(s, "iota_u32").unwrap();
    // nothing bound where the shader reads binding (0,0)
    assert!(d.dispatch(p, &[], [1, 1, 1]).is_err());
    let b = d.create_buffer("storage", 16).unwrap();
    // a group the pipeline does not have
    assert!(d.dispatch(p, &[(7, 0, b)], [1, 1, 1]).is_err());
    // the device stays usable after every error
    d.dispatch(p, &[(0, 0, b)], [1, 1, 1]).unwrap();
}

fn releasing_everything_leaves_nothing_live(d: &mut Device) {
    let before = d.live_resources();
    let b = d.create_buffer("storage", 16).unwrap();
    let t = d.create_texture(4, 4, 1, "rgba8unorm", false).unwrap();
    let s = d.create_shader(COMPUTE_WGSL).unwrap();
    let p = d.create_compute_pipeline(s, "iota_u32").unwrap();
    assert_eq!(d.live_resources(), before + 4);
    for h in [b, t, s, p] {
        d.release(h).unwrap();
    }
    assert_eq!(d.live_resources(), before);
}

fn adapter_caps_are_reported(d: &mut Device) {
    let c = d.caps();
    assert!(c.max_bind_groups >= 4 && c.max_compute_invocations_per_workgroup >= 256);
    assert!(c.max_compute_workgroup_size.iter().all(|v| *v >= 1));
    assert_eq!(d.require_shader_f16().is_ok(), c.shader_f16);
    assert_eq!(d.supports_shader_f16(), c.shader_f16);
    assert_eq!(d.supports_native_f64(), c.shader_f64);
}

/// Open `n` devices from `n` threads released by a barrier at the same instant, then do a trivial operation on each.
/// On the fake backend this proves the API is usable concurrently; on real hardware it reproduces the
/// Vulkan loader race in concurrent instance creation (Colab job 42) when `open` is not process-serialized.
fn concurrent_open(n: usize, open: fn() -> Option<Device>) {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
    let threads: Vec<_> = (0..n)
        .map(|i| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                let Some(mut d) = open() else { return false };
                let b = d.create_buffer("storage", 16).unwrap();
                d.write_buffer(b, 0, &[i as u8; 16]).unwrap();
                assert_eq!(
                    d.read_buffer(b, 0, 16).unwrap(),
                    vec![i as u8; 16],
                    "thread {}",
                    i
                );
                true
            })
        })
        .collect();
    let opened: Vec<bool> = threads
        .into_iter()
        .map(|t| t.join().expect("a thread panicked while opening"))
        .collect();
    assert!(
        opened.iter().all(|o| *o == opened[0]),
        "devices opened on some threads only: {:?}",
        opened
    );
}

/// `n` threads open and use a device, wait for each other, then drop their devices at the same instant. A hang
/// (a deadlock in concurrent device destruction, Colab job 43) fails after 120 s instead of stalling the suite.
fn concurrent_drop(n: usize, open: fn() -> Option<Device>) {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
    let (tx, rx) = std::sync::mpsc::channel();
    for i in 0..n {
        let (barrier, tx) = (barrier.clone(), tx.clone());
        std::thread::spawn(move || {
            let d = open().map(|mut d| {
                let b = d.create_buffer("storage", 16).unwrap();
                d.write_buffer(b, 0, &[i as u8; 16]).unwrap();
                d
            });
            let had = d.is_some();
            barrier.wait();
            drop(d);
            let _ = tx.send(had);
        });
    }
    drop(tx);
    let mut done = Vec::new();
    for _ in 0..n {
        done.push(
            rx.recv_timeout(std::time::Duration::from_secs(120))
                .expect("concurrent drops did not finish within 120 s: deadlock"),
        );
    }
    assert!(
        done.iter().all(|o| *o == done[0]),
        "devices opened on some threads only: {:?}",
        done
    );
}

#[test]
fn eight_threads_drop_fake_devices_at_once() {
    concurrent_drop(8, || Some(device()));
}

#[test]
fn eight_threads_drop_real_devices_at_once() {
    concurrent_drop(8, real_device);
}

#[test]
fn eight_threads_open_fake_devices_at_once() {
    concurrent_open(8, || Some(device()));
}

#[test]
fn eight_threads_open_real_devices_at_once() {
    concurrent_open(8, real_device);
}

macro_rules! conformance {
    ($($name:ident),* $(,)?) => {
        mod on_fake { use super::*; $( #[test] fn $name() { let mut d = device(); super::$name(&mut d); } )* }
        mod on_real { use super::*; $( #[test] fn $name() { if let Some(mut d) = real_device() { super::$name(&mut d); } } )* }
    };
}

conformance!(
    unaligned_buffer_ranges,
    compute_iota,
    double_four_elements,
    compute_golden_434k,
    texture_padding_round_trips,
    render_clear_with_depth,
    bad_input_is_an_error_not_a_panic,
    releasing_everything_leaves_nothing_live,
    adapter_caps_are_reported,
);

/// Without the feature `on_real` cases cannot run; under `WJ_REQUIRE_GPU=1` that must be loud, not a green skip.
#[test]
fn require_gpu_is_not_satisfied_by_a_featureless_build() {
    if gpu_required() {
        let built_with_gpu = cfg!(feature = "wgpu-backend");
        assert!(
            built_with_gpu,
            "WJ_REQUIRE_GPU=1 needs the wgpu-backend feature"
        );
    }
}

#[cfg(feature = "wgpu-backend")]
mod real_only {
    use super::*;

    #[test]
    fn the_adapter_is_hardware_and_reports_itself() {
        let Some(d) = real_device() else { return };
        let info = d.adapter_info();
        eprintln!(
            "adapter: {} / {} / {} / {} f16={} f64={}",
            info.name,
            info.backend,
            info.driver,
            info.kind.name(),
            d.supports_shader_f16(),
            d.supports_native_f64()
        );
        assert!(!info.name.is_empty() && info.backend != "fake");
        // With the test switch on a GPU-less lane the adapter is software; `open_refuses_what_only_the_test_switch_admits`
        // holds the policy there.
        #[cfg(not(feature = "software-adapter-for-tests"))]
        wj_gpu::check_adapter(&info).unwrap();
    }

    /// The listing names the adapter `open` takes: what `pick_adapter` picks from it is what `open` opened, with the caps
    /// the listing said; where the policy refuses every listed adapter, `open` fails too.
    #[cfg(feature = "wgpu-backend")]
    #[test]
    fn open_takes_the_adapter_picked_from_the_listing() {
        let listed = Device::list_adapters();
        let infos: Vec<_> = listed.iter().map(|(info, _)| info.clone()).collect();
        match wj_gpu::pick_adapter(&infos) {
            Ok(i) => {
                let d = Device::open().expect("a hardware adapter is listed, so open must open it");
                assert_eq!((d.adapter_info(), d.caps()), listed[i]);
            }
            Err(e) => {
                let refused = Device::open()
                    .err()
                    .expect("open took an adapter the policy refuses");
                assert_eq!(refused, e);
            }
        }
    }

    /// Gate G2 on a real driver stack. The test switch prefers hardware, so when it hands back a software adapter the
    /// machine has none, and `Device::open` must then refuse by name what the switch admitted (the lavapipe lane).
    /// When it hands back hardware, `Device::open` must open hardware too.
    #[cfg(feature = "software-adapter-for-tests")]
    #[test]
    fn open_refuses_what_only_the_test_switch_admits() {
        let Some(switched) = real_device() else {
            return;
        };
        let info = switched.adapter_info();
        match wj_gpu::check_adapter(&info) {
            Ok(()) => {
                let d = Device::open()
                    .expect("the test switch found hardware, so Device::open must open it");
                wj_gpu::check_adapter(&d.adapter_info())
                    .expect("Device::open picked a software adapter");
            }
            Err(_) => {
                let e = Device::open().err().unwrap_or_else(|| {
                    panic!(
                        "Device::open admitted software adapter \"{}\": only the test switch may",
                        info.name
                    )
                });
                assert!(
                    e.contains("refusing software adapter") && e.contains(&info.name),
                    "refusal does not name {}: {}",
                    info.name,
                    e
                );
            }
        }
    }

    const DRAW_WGSL: &str = "struct Out { @location(0) a: vec4<f32>, @location(1) b: u32 }\n\
@vertex fn vs(@location(0) p: vec3<f32>) -> @builtin(position) vec4<f32> { return vec4<f32>(p.x, p.y, 0.5, 1.0); }\n\
@fragment fn fs() -> Out { var o: Out; o.a = vec4<f32>(0.25, 0.5, 0.75, 1.0); o.b = 7u; return o; }\n";

    /// G4 shape: a 37x23 indexed draw into rgba32float + r32uint + depth32float, read back tight.
    #[test]
    fn draw_indexed_37x23_into_three_targets() {
        let Some(mut d) = real_device() else { return };
        let s = d.create_shader(DRAW_WGSL).unwrap();
        let p = d
            .create_render_pipeline(
                s,
                "vs",
                "fs",
                "float32x3",
                "rgba32float,r32uint",
                "depth32float",
                "triangle-list",
                "none",
            )
            .unwrap();
        let (w, h) = (37u32, 23u32);
        let a = d.create_texture(w, h, 1, "rgba32float", true).unwrap();
        let b = d.create_texture(w, h, 1, "r32uint", true).unwrap();
        let z = d.create_texture(w, h, 1, "depth32float", true).unwrap();
        let verts: Vec<u8> = [-1.0f32, -1.0, 0.0, 3.0, -1.0, 0.0, -1.0, 3.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let vb = d.create_buffer("vertex", 36).unwrap();
        d.write_buffer(vb, 0, &verts).unwrap();
        let ib = d.create_buffer("index", 12).unwrap();
        d.write_buffer(ib, 0, &le(&[0, 1, 2])).unwrap();
        let spec = RenderPassSpec {
            pipeline: p,
            binds: &[],
            colors: &[(a, [0.0; 4]), (b, [0.0; 4])],
            depth: Some((z, 1.0)),
            draws: &[(vb, ib, 3, 1)],
        };
        d.render(&spec).unwrap();
        let pa = d.read_texture(a, 0).unwrap();
        assert_eq!(pa.len(), (w * h * 16) as usize);
        for px in pa.chunks(16) {
            let f: Vec<f32> = px
                .chunks(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            assert_eq!(f, vec![0.25, 0.5, 0.75, 1.0]);
        }
        assert!(u32s(&d.read_texture(b, 0).unwrap()).iter().all(|v| *v == 7));
        let depth = d.read_texture(z, 0).unwrap();
        assert!(depth
            .chunks(4)
            .all(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]) == 0.5));
    }

    #[test]
    fn a_shader_error_carries_the_driver_message() {
        let Some(mut d) = real_device() else { return };
        let e = d
            .create_shader("@compute @workgroup_size(1) fn f() { let x: u32 = 1.5; }")
            .unwrap_err();
        assert!(e.starts_with("create_shader failed:"), "{}", e);
    }
}
