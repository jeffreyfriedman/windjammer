//! G3: bad input is an `Err` that says what is accepted. Nothing panics.
mod common;
use common::*;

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
