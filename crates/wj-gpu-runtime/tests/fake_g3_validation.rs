//! Fake-level G3: bad input is an `Err` that says what is accepted, and nothing panics. The design gate G3
//! (a compute golden over 434k structs, bit-equal to a CPU reference, on a real GPU) is still OPEN; see VERIFY.md.
mod common;
use common::*;
use wj_gpu::backend::*;
use wj_gpu::{Device, FakeBackend, FakeEntry};

#[test]
fn unknown_texture_format_lists_accepted() {
    let mut d = device();
    let err = d.create_texture(4, 4, 1, "rgba9", false).unwrap_err();
    assert!(err.contains("unknown texture format `rgba9`"), "{}", err);
    assert!(err.contains("rgba8unorm") && err.contains("depth32float"), "{}", err);
}

#[test]
fn unknown_buffer_kind_lists_accepted() {
    let mut d = device();
    let err = d.create_buffer("blob", 16).unwrap_err();
    assert!(err.contains("storage, uniform, index, vertex"), "{}", err);
}

#[test]
fn zero_sized_resources_are_errors() {
    let mut d = device();
    assert!(d.create_buffer("storage", 0).is_err());
    assert!(d.create_texture(0, 4, 1, "rgba8unorm", false).is_err());
    assert!(d.create_texture(4, 4, 0, "rgba8unorm", false).is_err());
}

#[test]
fn buffer_write_and_read_overrun_are_errors() {
    let mut d = device();
    let b = d.create_buffer("storage", 8).unwrap();
    assert!(d.write_buffer(b, 4, &[0u8; 8]).unwrap_err().contains("overruns"));
    assert!(d.read_buffer(b, 0, 9).unwrap_err().contains("overruns"));
    assert!(d.write_buffer(b, 0, &[1u8; 8]).is_ok());
}

#[test]
fn texture_write_must_match_the_mip_size() {
    let mut d = device();
    let t = d.create_texture(4, 4, 2, "rgba8unorm", false).unwrap();
    assert!(d.write_texture(t, 0, &[0u8; 10]).is_err());
    assert!(d.write_texture(t, 0, &[0u8; 64]).is_ok());
    assert!(d.write_texture(t, 1, &[0u8; 16]).is_ok());
    assert!(d.write_texture(t, 2, &[0u8; 4]).unwrap_err().contains("out of range"));
}

#[test]
fn bad_pipeline_strings_are_errors() {
    let mut d = device();
    let s = d.create_shader(RENDER_WGSL).unwrap();
    let e = d.create_render_pipeline(s, "vs_main", "fs_main", "float32x9", "rgba8unorm", "", "triangle-list", "back").unwrap_err();
    assert!(e.contains("unknown vertex format"), "{}", e);
    let e = d.create_render_pipeline(s, "vs_main", "fs_main", "float32x3", "rgba8unorm", "", "blobs", "back").unwrap_err();
    assert!(e.contains("accepted: triangle-list"), "{}", e);
    let e = d.create_render_pipeline(s, "vs_main", "fs_main", "float32x3", "rgba8unorm", "rgba8unorm", "triangle-list", "back").unwrap_err();
    assert!(e.contains("not a depth format"), "{}", e);
    let e = d.create_render_pipeline(s, "vs_missing", "fs_main", "float32x3", "rgba8unorm", "", "triangle-list", "back").unwrap_err();
    assert!(e.contains("vs_missing"), "{}", e);
}

#[test]
fn empty_shader_and_missing_entry_are_errors() {
    let mut d = device();
    assert!(d.create_shader("  ").is_err());
    let s = d.create_shader(COMPUTE_WGSL).unwrap();
    assert!(d.create_compute_pipeline(s, "nope").unwrap_err().contains("nope"));
}

#[test]
fn zero_workgroups_and_wrong_handle_kind_are_errors() {
    let mut d = device();
    let s = d.create_shader(COMPUTE_WGSL).unwrap();
    let p = d.create_compute_pipeline(s, "iota_u32").unwrap();
    let b = d.create_buffer("storage", 16).unwrap();
    assert!(d.dispatch(p, &[(0, 0, b)], [0, 1, 1]).is_err());
    // a buffer is not a pipeline
    assert!(d.dispatch(b, &[(0, 0, b)], [1, 1, 1]).unwrap_err().contains("expected"));
}

#[test]
fn render_targets_are_checked() {
    let mut d = device();
    let s = d.create_shader(RENDER_WGSL).unwrap();
    let p = d.create_render_pipeline(s, "vs_main", "fs_main", "float32x3", "rgba8unorm", "", "triangle-list", "back").unwrap();
    let plain = d.create_texture(4, 4, 1, "rgba8unorm", false).unwrap();
    let spec = wj_gpu::RenderPassSpec { pipeline: p, binds: &[], colors: &[(plain, [0.0; 4])], depth: None, draws: &[] };
    assert!(d.render(&spec).unwrap_err().contains("render target"));
}

// ---- Caller input never panics: every overflow and out-of-range case is a typed Err -------------------------

/// A device over a backend that checks nothing, so an `Err` here comes from `Device` itself.
fn permissive() -> Device {
    Device::new(Box::new(Permissive::new())).unwrap()
}

#[test]
fn buffer_offset_plus_len_overflow_is_an_error() {
    for mut d in [device(), permissive()] {
        let b = d.create_buffer("storage", 8).unwrap();
        let e = d.write_buffer(b, u64::MAX, &[0u8; 2]).unwrap_err();
        assert!(e.contains("overflows"), "{}", e);
        let e = d.read_buffer(b, u64::MAX, 2).unwrap_err();
        assert!(e.contains("overflows"), "{}", e);
        let e = d.read_buffer(b, 1, u64::MAX).unwrap_err();
        assert!(e.contains("overflows"), "{}", e);
    }
}

#[test]
fn device_range_checks_do_not_depend_on_the_backend() {
    let mut d = permissive();
    let b = d.create_buffer("storage", 8).unwrap();
    assert!(d.write_buffer(b, 4, &[0u8; 8]).unwrap_err().contains("overruns"));
    assert!(d.read_buffer(b, 0, 9).unwrap_err().contains("overruns"));
    assert!(d.read_buffer(b, 8, 1).unwrap_err().contains("overruns"));
    // in range reaches the backend, and an empty range at the end is fine
    assert!(d.write_buffer(b, 0, &[0u8; 8]).is_ok());
    assert!(d.read_buffer(b, 8, 0).is_ok());
}

#[test]
fn oversized_buffers_are_errors_not_allocations() {
    for mut d in [device(), permissive()] {
        let e = d.create_buffer("storage", u64::MAX).unwrap_err();
        assert!(e.contains("exceeds"), "{}", e);
        let e = d.create_buffer("storage", Limits::WEBGPU_DEFAULT.max_buffer_size + 1).unwrap_err();
        assert!(e.contains("exceeds"), "{}", e);
    }
    // the fake enforces its limit even when called directly, without Device in front of it
    let mut f = fake();
    assert!(f.create_buffer(BufferKind::Storage, u64::MAX).unwrap_err().contains("exceeds"));
}

#[test]
fn texture_size_overflow_is_an_error() {
    for mut d in [device(), permissive()] {
        // 65536 x 65536 rgba8 overflows a u32 multiply
        let e = d.create_texture(65536, 65536, 1, "rgba8unorm", false).unwrap_err();
        assert!(e.contains("dimension limit"), "{}", e);
        let e = d.create_texture(u32::MAX, u32::MAX, 1, "rgba32float", false).unwrap_err();
        assert!(e.contains("dimension limit"), "{}", e);
        // inside the dimension limit but over the byte limit
        let e = d.create_texture(8192, 8192, 1, "rgba32float", false).unwrap_err();
        assert!(e.contains("byte limit"), "{}", e);
        let e = d.create_texture(4, 4, 33, "rgba8unorm", false).unwrap_err();
        assert!(e.contains("mip"), "{}", e);
    }
}

#[test]
fn texture_overflow_is_an_error_in_the_backend_too() {
    // Backends are public: with limits that admit anything, the checked arithmetic is what stands in the way.
    let huge = Limits { max_buffer_size: u64::MAX, max_texture_dimension: u32::MAX, max_workgroups_per_dimension: u32::MAX };
    let mut f = fake().with_limits(huge);
    let desc = TextureDesc { width: u32::MAX, height: u32::MAX, mips: 1, format: wj_gpu::formats::Format::Rgba32Float, render_target: false };
    assert!(f.create_texture(&desc).unwrap_err().contains("overflows"));
    assert!(padded_bytes_per_row(65536, 65536).unwrap_err().contains("overflows"));
}

#[test]
fn texture_write_and_read_are_checked_by_the_device() {
    let mut d = Device::new(Box::new(Permissive::new())).unwrap();
    let t = d.create_texture(4, 4, 2, "rgba8unorm", false).unwrap();
    assert!(d.write_texture(t, 0, &[0u8; 10]).unwrap_err().contains("does not match"));
    assert!(d.write_texture(t, 2, &[0u8; 4]).unwrap_err().contains("out of range"));
    assert!(d.write_texture(t, u32::MAX, &[0u8; 4]).unwrap_err().contains("out of range"));
    assert!(d.read_texture(t, 7).unwrap_err().contains("out of range"));
    assert!(d.read_texture(t, u32::MAX).unwrap_err().contains("out of range"));
}

#[test]
fn dispatch_thread_count_overflow_is_an_error() {
    // Device refuses an over-limit dispatch before any backend sees it ...
    for mut d in [device(), permissive()] {
        let s = d.create_shader(COMPUTE_WGSL).unwrap();
        let p = d.create_compute_pipeline(s, "iota_u32").unwrap();
        let b = d.create_buffer("storage", 16).unwrap();
        let e = d.dispatch(p, &[(0, 0, b)], [u32::MAX; 3]).unwrap_err();
        assert!(e.contains("exceeds"), "{}", e);
    }
    // ... and the fake's own u64 thread count is checked when it is driven directly.
    let mut f = fake();
    let s = f.create_shader(COMPUTE_WGSL).unwrap();
    let p = f.create_compute_pipeline(s, "iota_u32").unwrap();
    let b = f.create_buffer(BufferKind::Storage, 16).unwrap();
    let pass = PassDesc {
        kind: PassKind::Compute { pipeline: p },
        binds: vec![BindEntry { group: 0, binding: 0, target: BindTarget::Buffer(b) }],
        colors: Vec::new(),
        depth: None,
        draws: Vec::new(),
        dispatches: vec![[u32::MAX; 3]],
    };
    assert!(f.submit(&pass).unwrap_err().contains("overflows"));
}

// ---- The fake never selects a program by name or substring, and never swaps a user's shader ----------------

#[test]
fn a_user_shader_is_never_replaced_by_a_built_in() {
    let mut d = device();
    // Same entry name as a built-in, different source: refused, not silently run as `double_u32`.
    let user = "@group(0) @binding(0) var<storage, read_write> data: array<u32>;\n\
                @compute @workgroup_size(64) fn double_u32(@builtin(global_invocation_id) id: vec3<u32>) { data[id.x] = 7u; }\n";
    let e = d.create_shader(user).unwrap_err();
    assert!(e.contains("cannot execute WGSL") && e.contains("never substituted"), "{}", e);
}

#[test]
fn entry_points_match_exactly_never_by_substring() {
    let mut d = device();
    let s = d.create_shader(COMPUTE_WGSL).unwrap();
    // "u32" and "data" both occur in the source text; neither is an entry point.
    for bad in ["u32", "data", "iota", "double_u32 ", "IOTA_U32", ""] {
        let e = d.create_compute_pipeline(s, bad).unwrap_err();
        assert!(e.contains("not registered"), "`{}`: {}", bad, e);
    }
    assert!(d.create_compute_pipeline(s, "iota_u32").is_ok());
    let r = d.create_shader(RENDER_WGSL).unwrap();
    let e = d.create_compute_pipeline(r, "vs_main").unwrap_err();
    assert!(e.contains("not a compute entry"), "{}", e);
}

#[test]
fn render_entries_are_typed() {
    let mut d = device();
    let r = d.create_shader(RENDER_WGSL).unwrap();
    // vertex and fragment entries swapped
    let e = d.create_render_pipeline(r, "fs_main", "vs_main", "float32x3", "rgba8unorm", "", "triangle-list", "back").unwrap_err();
    assert!(e.contains("not a vertex entry"), "{}", e);
}

#[test]
fn the_program_is_fixed_when_the_pipeline_is_created() {
    // The same source registered with the compute entries swapped runs the swapped programs.
    let swapped = FakeBackend::hardware().with_shader(
        COMPUTE_WGSL,
        &[("iota_u32", FakeEntry::Compute(wj_gpu::FakeProgram::DoubleU32)), ("double_u32", FakeEntry::Compute(wj_gpu::FakeProgram::IotaU32))],
    );
    let mut d = Device::new(Box::new(swapped)).unwrap();
    let s = d.create_shader(COMPUTE_WGSL).unwrap();
    let p = d.create_compute_pipeline(s, "iota_u32").unwrap();
    let b = d.create_buffer("storage", 16).unwrap();
    d.write_buffer(b, 0, &[1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0]).unwrap();
    d.dispatch(p, &[(0, 0, b)], [1, 1, 1]).unwrap();
    assert_eq!(u32s(&d.read_buffer(b, 0, 16).unwrap()), vec![2, 4, 6, 8], "registration, not the entry name, picks the program");
}

#[test]
fn the_device_reports_native_f64_from_its_backend() {
    assert!(!device().supports_native_f64());
    assert!(Device::new(Box::new(fake().with_native_f64(true))).unwrap().supports_native_f64());
}

// PLANTED FAILURE (CI proof, reverted in the next commit)
#[test]
fn planted_failure_for_ci_proof() {
    assert!(std::env::var("PLANTED_NEVER_SET").is_ok(), "planted failure: wj-gpu-tests must go red");
}
