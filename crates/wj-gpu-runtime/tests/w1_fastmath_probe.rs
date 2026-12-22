//! W1 probe: does the Metal shader compiler run with fast math?
//!
//! One compute kernel whose answers differ between fast math and IEEE-precise math. Inputs come from a storage
//! buffer, so nothing is folded at WGSL or MSL front-end time. Lanes of the output:
//!   0: `x != x` for x = NaN                      precise 1, fast 0 (compiler assumes no NaN)
//!   1: `(y - y) != (y - y)` for y = +inf          precise 1 (inf - inf = NaN), fast 0 (folds y - y to 0)
//!   2: x is neither `< 1` nor `>= 1` for x = NaN  precise 1 (unordered), fast 0
//!   3: bits of `a * b + c` with a = b = 1 + 2^-12, c = -(1 + 2^-11)
//!                                                 precise (separate round) 0x00000000, contracted fma 0x33800000
//! Lanes 0 to 2 are the verdict. Lane 3 is reported only: contraction is allowed by IEEE-safe mode on some drivers.
//!
//! `WJ_PROBE_EXPECT` = `precise` (default) asserts lanes 0 to 2 are all 1. `fast` asserts that at least one is 0. The
//! probe's must-fail is run by hand, not by VERIFY-metal-precise.sh (which runs `precise` only): with both
//! `wj_precise_math(&options);` calls in the carried wgpu-hal commented out, `WJ_PROBE_EXPECT=precise` must fail and
//! `WJ_PROBE_EXPECT=fast` must pass. The test skips with a message when there is no hardware adapter.
#![cfg(feature = "wgpu-backend")]

const WGSL: &str = r#"
@group(0) @binding(0) var<storage, read> inp: array<f32>;
@group(0) @binding(1) var<storage, read_write> out: array<u32>;
@compute @workgroup_size(1)
fn main() {
    let x = inp[0];
    let y = inp[1];
    let a = inp[2];
    let b = inp[3];
    let c = inp[4];
    out[0] = select(0u, 1u, x != x);
    out[1] = select(0u, 1u, (y - y) != (y - y));
    out[2] = select(0u, 1u, !(x < 1.0) && !(x >= 1.0));
    out[3] = bitcast<u32>(a * b + c);
}
"#;

fn run_kernel() -> Option<(String, [u32; 4])> {
    // the production way in: the shared instance, the lifecycle lock, hardware only
    let mut d = wj_gpu::Device::open().ok()?;
    let info = d.adapter_info();
    let e = 1.0f32 + 2f32.powi(-12);
    let inputs: [f32; 5] = [f32::NAN, f32::INFINITY, e, e, -(1.0 + 2f32.powi(-11))];
    let bytes: Vec<u8> = inputs
        .iter()
        .flat_map(|v| v.to_bits().to_le_bytes())
        .collect();
    let mut run = || -> Result<Vec<u8>, String> {
        let shader = d.create_shader(WGSL)?;
        let pipeline = d.create_compute_pipeline(shader, "main")?;
        let input = d.create_buffer("storage", bytes.len() as u64)?;
        d.write_buffer(input, 0, &bytes)?;
        let output = d.create_buffer("storage", 16)?;
        d.dispatch(pipeline, &[(0, 0, input), (0, 1, output)], [1, 1, 1])?;
        d.read_buffer(output, 0, 16)
    };
    let data = run().expect("the probe kernel runs on the hardware adapter");
    let mut out = [0u32; 4];
    for (o, w) in out.iter_mut().zip(data.as_chunks::<4>().0) {
        *o = u32::from_le_bytes(*w);
    }
    Some((format!("{} / {}", info.name, info.backend), out))
}

#[test]
fn metal_math_mode_probe() {
    let Some((label, lanes)) = run_kernel() else {
        // a run that expects a verdict (the verify script) or demands a device must not pass without one
        let demanded = std::env::var_os("WJ_PROBE_EXPECT").is_some()
            || std::env::var("WJ_GPU_REQUIRE_DEVICE").as_deref() == Ok("1");
        assert!(!demanded, "W1 PROBE: no hardware GPU adapter, but WJ_PROBE_EXPECT or WJ_GPU_REQUIRE_DEVICE=1 asks for a verdict");
        eprintln!("W1 PROBE SKIPPED: no hardware GPU adapter");
        return;
    };
    let verdict = lanes[..3].iter().all(|&v| v == 1);
    eprintln!(
        "W1 PROBE adapter={label} lanes(nan_ne, inf_minus_inf, unordered)={:?} fma_bits=0x{:08x}",
        &lanes[..3],
        lanes[3]
    );
    eprintln!(
        "W1 PROBE MATH={} fma_contracted={}",
        if verdict { "precise" } else { "fast" },
        lanes[3] != 0
    );
    match std::env::var("WJ_PROBE_EXPECT").as_deref() {
        Ok("fast") => assert!(
            !verdict,
            "expected fast math (unpatched wgpu-hal) but every NaN/inf lane was IEEE-precise"
        ),
        _ => assert!(
            verdict,
            "fast math detected: NaN/inf lanes {:?} should all be 1 under precise math",
            &lanes[..3]
        ),
    }
}
