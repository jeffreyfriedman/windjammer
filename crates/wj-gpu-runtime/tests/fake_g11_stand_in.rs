//! STAND-IN for the design gate G11 (interpreted and compiled runs give equal outputs). This is NOT that gate.
//! It runs the fake's registered built-in programs and compares with a CPU reference. The fake computes the
//! golden itself, so a pass here proves the plumbing (handles, bindings, readback) and nothing about a GPU.
//! The design gates G3 (434k-struct compute golden), G4 and G11 are still OPEN; see VERIFY.md.
mod common;
use common::*;

fn run(entry: &str, seed: Option<Vec<u32>>) -> Vec<u32> {
    let mut d = device();
    let s = d.create_shader(COMPUTE_WGSL).unwrap();
    let p = d.create_compute_pipeline(s, entry).unwrap();
    let b = d.create_buffer("storage", 256).unwrap();
    if let Some(v) = seed {
        let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        d.write_buffer(b, 0, &bytes).unwrap();
    }
    d.dispatch(p, &[(0, 0, b)], [1, 1, 1]).unwrap();
    u32s(&d.read_buffer(b, 0, 256).unwrap())
}

#[test]
fn fake_iota_matches_the_cpu_reference() {
    let got = run("iota_u32", None);
    let want: Vec<u32> = (0..64).collect();
    assert_eq!(got, want);
}

#[test]
fn fake_double_matches_the_cpu_reference() {
    let got = run("double_u32", Some((1..=64).collect()));
    let want: Vec<u32> = (1..=64).map(|x| x * 2).collect();
    assert_eq!(got, want);
}

#[test]
fn fake_run_repeats_exactly() {
    assert_eq!(run("iota_u32", None), run("iota_u32", None));
}

#[test]
fn fake_render_clear_reads_back_the_clear_color() {
    let mut d = device();
    let s = d.create_shader(RENDER_WGSL).unwrap();
    let p = d.create_render_pipeline(s, "vs_main", "fs_main", "float32x3", "rgba8unorm", "depth32float", "triangle-list", "back").unwrap();
    let color = d.create_texture(65, 3, 1, "rgba8unorm", true).unwrap();
    let depth = d.create_texture(65, 3, 1, "depth32float", true).unwrap();
    let vb = d.create_buffer("vertex", 36).unwrap();
    let ib = d.create_buffer("index", 12).unwrap();
    let spec = wj_gpu::RenderPassSpec {
        pipeline: p,
        binds: &[],
        colors: &[(color, [1.0, 0.5, 0.0, 1.0])],
        depth: Some((depth, 1.0)),
        draws: &[(vb, ib, 3, 1)],
    };
    d.render(&spec).unwrap();
    let px = d.read_texture(color, 0).unwrap();
    assert_eq!(px.len(), 65 * 3 * 4);
    assert!(px.chunks(4).all(|c| c == [255, 128, 0, 255]));
    let z = d.read_texture(depth, 0).unwrap();
    assert!(z.chunks(4).all(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]) == 1.0));
}
