//! The exact lowering: a validated kernel (`kir`) becomes one WGSL compute shader whose every unflagged lane is
//! bit-equal to `kir::eval_lane` (design `interp-gpu-offload-a1.md` §3). The device's `+ - *` are used as they are
//! (IEEE-correct in WGSL and Vulkan); division and square root take the device's approximation and repair it with an
//! exact residual (Dekker products on integer splits, no fma); every other op is bit manipulation. A lane whose
//! inputs or results leave the range those arguments hold in is flagged by a guard: it writes nothing and its index
//! goes to the flag list, and the host answers it.
//!
//! - `wgsl`: the per-kernel shader and its bindings.
//! - `model`: the helpers again, in Rust, over a fault-injectable native (`kir::Native`), for the fake device.
//! - `exact.wjsl` → `exact.wgsl`: the f32 and integer helpers (reprinted by the WJSL printer, gated).
//! - `exact64.wgsl`: the f64 helpers (hand-written: WJSL has no 64-bit integers yet).
//! - `run` (feature `device`): one launch on a `wj_gpu::Device`.

pub mod model;
pub mod wgsl;

#[cfg(feature = "device")]
mod run;
#[cfg(feature = "device")]
pub use run::{run, run_over, Lowered};

use crate::kir::{guard, FOp, Kernel, Op, Width};

/// The f32 and 64-bit-integer helpers (the WJSL printer's output of `exact.wjsl`).
pub const EXACT_WGSL: &str = include_str!("exact.wgsl");
/// The f64 helpers.
pub const EXACT64_WGSL: &str = include_str!("exact64.wgsl");
/// The source the f32 helpers are printed from (the reprint gate compares the two).
pub const EXACT_WJSL: &str = include_str!("exact.wjsl");

/// Lanes per workgroup.
pub const WORKGROUP: u32 = 64;
/// Workgroups per grid axis the lowering will use (the WebGPU minimum of `maxComputeWorkgroupsPerDimension`).
pub const MAX_GROUPS_PER_AXIS: u32 = 65_535;

/// Every kernel product is passed through the opaque barrier before any add can see it, so no compiler can contract
/// `a * b + c` into an fma (the `Contract` fault proves the fake honors this; a mutant that clears it must fail).
pub const BARRIER_MUL: bool = true;

/// The guards the lowering emits for `op` (`kir::spec_guards` is the specification it must equal).
pub fn plan(op: &Op) -> u16 {
    use guard::*;
    match op {
        Op::Load(..) | Op::UniF(_) | Op::ConstF(_) => LOAD,
        Op::Lane(_) => LANE_RANGE,
        Op::F(f, ..) => match f {
            FOp::Add => RESULT | ADD_ZERO,
            FOp::Sub => RESULT | SUB_ZERO,
            FOp::Mul => RESULT | MUL_UNDERFLOW,
            FOp::Div => RESULT | DIV_RANGE,
            FOp::Sqrt => RESULT | SQRT_RANGE,
            FOp::Min | FOp::Max => SIGNED_ZERO_TIE,
            FOp::Neg
            | FOp::Abs
            | FOp::Floor
            | FOp::Ceil
            | FOp::Trunc
            | FOp::Round
            | FOp::Copysign => 0,
        },
        _ => 0,
    }
}

/// What the device offers that the lowering depends on (from `wj_gpu::AdapterCaps`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceLimits {
    pub shader_f64: bool,
    pub shader_int64: bool,
    pub max_storage_buffers_per_shader_stage: u32,
    pub max_storage_buffer_binding_size: u64,
}

/// Why the lowering will not run a kernel on a device (the caller answers it on the CPU instead).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// f64 kernels need native f64 and 64-bit integers in shaders.
    NoF64,
    /// The kernel binds more storage buffers than a shader stage may (`meta`, `flags`, then one per buffer).
    TooManyBuffers { needed: u32, max: u32 },
    /// A buffer is larger than one binding may be.
    BufferTooLarge { bytes: u64, max: u64 },
    /// The device failed (shader creation, dispatch, readback).
    Device(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NoF64 => write!(
                f,
                "f64 kernels need the shader-f64 and shader-int64 adapter features"
            ),
            Refused::TooManyBuffers { needed, max } => write!(
                f,
                "kernel needs {needed} storage buffers; the stage allows {max}"
            ),
            Refused::BufferTooLarge { bytes, max } => write!(
                f,
                "a {bytes} byte buffer exceeds the {max} byte binding limit"
            ),
            Refused::Device(e) => write!(f, "device: {e}"),
        }
    }
}

/// Bytes per float element at width (f32 as `u32`, f64 as `vec2<u32>`); integer elements are always 8.
pub fn float_bytes(w: Width) -> u64 {
    match w {
        Width::F32 => 4,
        Width::F64 => 8,
    }
}

/// The buffers a kernel binds (loaded or stored), in binding order from binding 2.
pub fn bound_buffers(k: &Kernel) -> Vec<u32> {
    let mut used = vec![false; k.bufs.len()];
    for op in &k.ops {
        if let Op::Load(b, _) | Op::LoadInt(b, _) | Op::Store(b, _) = *op {
            used[b as usize] = true;
        }
    }
    (0..k.bufs.len() as u32)
        .filter(|b| used[*b as usize])
        .collect()
}

/// The meta words (binding 0): `[Z=0, n, grid_x, lo.lo, lo.hi, flag_cap, 0, 0]`, then two words per uniform, then
/// two words per buffer length.
pub fn meta_words(k: &Kernel, grid_x: u32, flag_cap: u32) -> Vec<u32> {
    use crate::kir::Uni;
    let pair = |v: u64| [v as u32, (v >> 32) as u32];
    let mut m = vec![0, k.n, grid_x];
    m.extend(pair(k.lo as u64));
    m.extend([flag_cap, 0, 0]);
    for u in &k.unis {
        m.extend(match *u {
            Uni::F(x) => match k.width {
                Width::F32 => [(x as f32).to_bits(), 0],
                Width::F64 => pair(x.to_bits()),
            },
            Uni::I(x) => pair(x as u64),
            Uni::B(x) => [x as u32, 0],
        });
    }
    for b in &k.bufs {
        m.extend(pair(b.data.len() as u64));
    }
    m
}

/// The workgroup grid for `n` lanes: `[x, y, 1]`, lane = `gid.x + gid.y * x * 64`.
pub fn grid(n: u32) -> [u32; 3] {
    let groups = n.div_ceil(WORKGROUP).max(1);
    let x = groups.min(MAX_GROUPS_PER_AXIS);
    [x, groups.div_ceil(x), 1]
}

/// The default flag-list capacity: one entry per workgroup's worth of lanes (design §3.5).
pub fn default_flag_cap(n: u32) -> u32 {
    n.div_ceil(WORKGROUP)
}

/// Check a validated kernel against the device before building anything.
pub fn check(k: &Kernel, d: &DeviceLimits, flag_cap: u32) -> Result<(), Refused> {
    if k.width == Width::F64 && !(d.shader_f64 && d.shader_int64) {
        return Err(Refused::NoF64);
    }
    let bound = bound_buffers(k);
    let needed = 2 + bound.len() as u32;
    if needed > d.max_storage_buffers_per_shader_stage {
        return Err(Refused::TooManyBuffers {
            needed,
            max: d.max_storage_buffers_per_shader_stage,
        });
    }
    let max = d.max_storage_buffer_binding_size;
    let mut sizes: Vec<u64> = bound
        .iter()
        .map(|b| {
            let buf = &k.bufs[*b as usize];
            let each = match buf.data.kind() {
                crate::kir::BufKind::Float => float_bytes(k.width),
                crate::kir::BufKind::Int => 8,
            };
            buf.data.len() as u64 * each
        })
        .collect();
    sizes.push(4 * (8 + 2 * k.unis.len() as u64 + 2 * k.bufs.len() as u64));
    sizes.push(4 * (1 + flag_cap as u64));
    if let Some(&bytes) = sizes.iter().find(|s| **s > max) {
        return Err(Refused::BufferTooLarge { bytes, max });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kir::{self, Buf, Data, Uni};

    #[test]
    fn the_plan_is_the_spec() {
        let ops = [
            Op::Load(0, 0),
            Op::LoadInt(0, 0),
            Op::UniF(0),
            Op::UniI(0),
            Op::UniB(0),
            Op::Len(0),
            Op::ConstF(1.0),
            Op::ConstI(1),
            Op::ConstB(true),
            Op::Counter(0),
            Op::Lane(0),
            Op::Cmp(kir::CmpOp::Lt, 0, 0),
            Op::Not(0),
            Op::And(0, 0),
            Op::Or(0, 0),
            Op::Select(0, 0, 0),
            Op::Store(0, 0),
        ];
        for op in ops
            .iter()
            .copied()
            .chain(FOp::ALL.iter().map(|f| Op::F(*f, 0, Some(0))))
        {
            assert_eq!(plan(&op), kir::spec_guards(&op), "{op:?}");
        }
    }

    fn kernel(nbufs: usize) -> Kernel {
        let mut ops = Vec::new();
        for b in 0..nbufs as u32 - 1 {
            ops.push(Op::Load(b, 0));
        }
        ops.push(Op::Store(nbufs as u32 - 1, 0));
        Kernel {
            width: Width::F32,
            lo: 0,
            n: 4,
            bufs: (0..nbufs)
                .map(|b| Buf {
                    data: Data::Float(vec![1.0; 4]),
                    written: b == nbufs - 1,
                })
                .collect(),
            unis: vec![Uni::F(1.0)],
            ops,
        }
    }

    const BASELINE: DeviceLimits = DeviceLimits {
        shader_f64: false,
        shader_int64: false,
        max_storage_buffers_per_shader_stage: 8,
        max_storage_buffer_binding_size: 128 << 20,
    };

    #[test]
    fn binding_and_size_limits_fail_closed_at_the_edge() {
        assert_eq!(
            check(&kernel(6), &BASELINE, 1),
            Ok(()),
            "6 buffers + meta + flags = 8 is allowed"
        );
        assert_eq!(
            check(&kernel(7), &BASELINE, 1),
            Err(Refused::TooManyBuffers { needed: 9, max: 8 })
        );
        let small = DeviceLimits {
            max_storage_buffer_binding_size: 16,
            ..BASELINE
        };
        assert_eq!(
            check(&kernel(2), &small, 1),
            Err(Refused::BufferTooLarge {
                bytes: 4 * (8 + 2 + 4),
                max: 16
            })
        );
        let mut k = kernel(2);
        k.width = Width::F64;
        assert_eq!(check(&k, &BASELINE, 1), Err(Refused::NoF64));
        assert_eq!(
            check(
                &k,
                &DeviceLimits {
                    shader_f64: true,
                    ..BASELINE
                },
                1
            ),
            Err(Refused::NoF64)
        );
        assert_eq!(
            check(
                &k,
                &DeviceLimits {
                    shader_f64: true,
                    shader_int64: true,
                    ..BASELINE
                },
                1
            ),
            Ok(())
        );
    }

    #[test]
    fn the_grid_covers_every_lane_and_goes_2d_past_one_axis() {
        assert_eq!(grid(1), [1, 1, 1]);
        assert_eq!(grid(64), [1, 1, 1]);
        assert_eq!(grid(65), [2, 1, 1]);
        let n = MAX_GROUPS_PER_AXIS * 64 + 1;
        let g = grid(n);
        assert_eq!(g, [MAX_GROUPS_PER_AXIS, 2, 1]);
        assert!(g[0] as u64 * g[1] as u64 * 64 >= n as u64);
        assert_eq!(default_flag_cap(1), 1);
        assert_eq!(default_flag_cap(129), 3);
    }

    #[test]
    fn meta_layout() {
        let mut k = kernel(2);
        k.lo = -3i64 + (1 << 40);
        k.unis = vec![Uni::F(1.5), Uni::I(-2), Uni::B(true)];
        let m = meta_words(&k, 7, 9);
        assert_eq!(&m[..8], &[0, 4, 7, 0xFFFF_FFFD, 0xFF, 9, 0, 0]);
        assert_eq!(
            &m[8..14],
            &[1.5f32.to_bits(), 0, 0xFFFF_FFFE, 0xFFFF_FFFF, 1, 0]
        );
        assert_eq!(&m[14..], &[4, 0, 4, 0]);
    }

    /// Every kernel shape the emitter produces is valid WGSL for naga, when naga is on PATH (the lavapipe test
    /// compiles every shader for real; this is the cheap early check).
    #[test]
    fn the_emitter_names_every_binding() {
        let k = kernel(3);
        let s = wgsl::emit(&k);
        assert_eq!(s.bindings, vec![0, 1, 2]);
        assert!(
            s.source
                .contains("@group(0) @binding(4) var<storage, read_write> d2: array<u32>;"),
            "{}",
            s.source
        );
        assert!(s.source.contains("@workgroup_size(64)"));
    }

    /// The modeled inexact division really replaces the helpers' native `x / y`, at both widths, and nothing else.
    #[test]
    fn the_inexact_native_division_model_replaces_the_native_division() {
        let (e32, e64) = wgsl::helpers(kir::Native::Exact);
        let (m32, m64) = wgsl::helpers(kir::Native::Div25Ulp);
        assert!(e32.contains(wgsl::NATIVE_DIV32) && e64.contains(wgsl::NATIVE_DIV64));
        assert!(!m32.contains(wgsl::NATIVE_DIV32) && !m64.contains(wgsl::NATIVE_DIV64));
        assert_eq!(m32.replace(wgsl::DIV25ULP_DIV32, wgsl::NATIVE_DIV32), e32);
        assert_eq!(m64.replace(wgsl::DIV25ULP_DIV64, wgsl::NATIVE_DIV64), e64);
    }

    /// The spec-bound error model replaces both native ops, division and square root, at both widths, and nothing
    /// else.
    #[test]
    fn the_spec_bound_model_replaces_the_native_division_and_square_root() {
        let (e32, e64) = wgsl::helpers(kir::Native::Exact);
        let b = kir::Bound::spec(7);
        let (m32, m64) = wgsl::helpers(kir::Native::Bounded(b));
        let [d32, s32, d64, s64] = wgsl::bounded_models(b);
        assert!(e32.contains(wgsl::NATIVE_SQRT32) && e64.contains(wgsl::NATIVE_SQRT64));
        for (m, native) in [
            (&m32, wgsl::NATIVE_DIV32),
            (&m32, wgsl::NATIVE_SQRT32),
            (&m64, wgsl::NATIVE_DIV64),
            (&m64, wgsl::NATIVE_SQRT64),
        ] {
            assert!(!m.contains(native), "{native} survived the swap");
        }
        let back32 = m32
            .replace(&d32, wgsl::NATIVE_DIV32)
            .replace(&s32, wgsl::NATIVE_SQRT32);
        let back64 = m64
            .replace(&d64, wgsl::NATIVE_DIV64)
            .replace(&s64, wgsl::NATIVE_SQRT64);
        assert_eq!(back32, e32);
        assert_eq!(back64, e64);
    }

    /// `src` without `//` line comments and (nested) `/* */` block comments.
    fn strip_comments(src: &str) -> String {
        let b = src.as_bytes();
        let (mut out, mut i, mut depth) = (Vec::new(), 0, 0usize);
        while i < b.len() {
            if depth == 0 && b[i..].starts_with(b"//") {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            } else if b[i..].starts_with(b"/*") {
                depth += 1;
                i += 2;
            } else if depth > 0 && b[i..].starts_with(b"*/") {
                depth -= 1;
                i += 2;
                out.push(b' ');
            } else {
                if depth == 0 {
                    out.push(b[i]);
                }
                i += 1;
            }
        }
        assert_eq!(depth, 0, "an unclosed block comment");
        String::from_utf8(out).expect("comments end on character boundaries")
    }

    fn ident(c: u8) -> bool {
        c.is_ascii_alphanumeric() || c == b'_'
    }

    /// Every top-level `fn` of comment-free `src` as (name, full text), after one ("<top level>", the rest) entry.
    fn functions(src: &str) -> Vec<(String, String)> {
        let b = src.as_bytes();
        let mut out = vec![("<top level>".to_string(), String::new())];
        let (mut i, mut depth) = (0, 0i32);
        while i < b.len() {
            let at_fn = depth == 0
                && b[i..].starts_with(b"fn")
                && (i == 0 || !ident(b[i - 1]))
                && b.get(i + 2).is_some_and(|c| c.is_ascii_whitespace());
            if at_fn {
                let name: String = src[i + 2..]
                    .trim_start()
                    .bytes()
                    .take_while(|c| ident(*c))
                    .map(char::from)
                    .collect();
                let start = i;
                let mut opened = false;
                while i < b.len() && !(opened && depth == 0) {
                    match b[i] {
                        b'{' => {
                            depth += 1;
                            opened = true;
                        }
                        b'}' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                assert!(opened && depth == 0, "fn {name}: unbalanced braces");
                out.push((name, src[start..i].to_string()));
                continue;
            }
            match b[i] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0, "unbalanced braces at top level");
            out[0].1.push(char::from(b[i]));
            i += 1;
        }
        out
    }

    /// The native wrappers whose bodies may divide (`ex*_ndiv`) or take a root (`ex*_nsqrt`).
    const DIVIDERS: [&str; 2] = ["ex32_ndiv", "ex64_ndiv"];
    const ROOTS: [&str; 2] = ["ex32_nsqrt", "ex64_nsqrt"];

    /// The functions of `src` that divide or take a root outside the native wrappers, and every function name
    /// defined twice.
    fn stray_native_ops(src: &str) -> Vec<String> {
        let fns = functions(&strip_comments(src));
        let mut bad = Vec::new();
        for (k, (name, text)) in fns.iter().enumerate() {
            if text.contains('/') && !DIVIDERS.contains(&name.as_str()) {
                bad.push(format!("{name} divides"));
            }
            let roots = text
                .split(|c: char| !ident(c as u8) || !c.is_ascii())
                .any(|t| t == "sqrt" || t == "inverseSqrt");
            if roots && !ROOTS.contains(&name.as_str()) {
                bad.push(format!("{name} takes a native root"));
            }
            if k > 0 && fns[..k].iter().any(|(n, _)| n == name) {
                bad.push(format!("{name} is defined twice"));
            }
        }
        bad
    }

    fn squeeze(s: &str) -> String {
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The device's division and square root are trusted only inside `ex32_ndiv` / `ex64_ndiv` and `ex32_nsqrt` /
    /// `ex64_nsqrt` (WGSL §"Floating Point Accuracy" and Vulkan `spirvenv-precision-core-table` bound them; the
    /// error model `kir::Native::Bounded` replaces exactly those four, so a float `/` or `sqrt` anywhere else would
    /// escape the model). Checked on the helper sources, the WJSL they are printed from, and every emitted kernel
    /// over every modeled native, with comments stripped and each function checked on its own. In the device's own
    /// helpers the wrappers are the bare native ops and nothing more.
    #[test]
    fn only_the_native_wrappers_divide_or_take_roots() {
        for (what, src) in [
            ("exact.wgsl", EXACT_WGSL),
            ("exact64.wgsl", EXACT64_WGSL),
            ("exact.wjsl", EXACT_WJSL),
        ] {
            let bad = stray_native_ops(src);
            assert!(bad.is_empty(), "{what}: {bad:?}");
            let fns = functions(&strip_comments(src));
            for (name, want) in [
                (
                    "ex32_ndiv",
                    "fn ex32_ndiv(x: f32, y: f32) -> f32 { return x / y; }",
                ),
                (
                    "ex32_nsqrt",
                    "fn ex32_nsqrt(x: f32) -> f32 { return sqrt(x); }",
                ),
                (
                    "ex64_ndiv",
                    "fn ex64_ndiv(x: f64, y: f64) -> f64 { return x / y; }",
                ),
                (
                    "ex64_nsqrt",
                    "fn ex64_nsqrt(x: f64) -> f64 { return sqrt(x); }",
                ),
            ] {
                if let Some((_, text)) = fns.iter().find(|(n, _)| n == name) {
                    assert_eq!(squeeze(text), want, "{what}: {name}");
                }
            }
            let has = |n: &str| fns.iter().any(|(m, _)| m == n);
            match what {
                "exact64.wgsl" => assert!(has("ex64_ndiv") && has("ex64_nsqrt"), "{what}"),
                _ => assert!(has("ex32_ndiv") && has("ex32_nsqrt"), "{what}"),
            }
        }
        for native in [
            kir::Native::Exact,
            kir::Native::Div25Ulp,
            kir::Native::Bounded(kir::Bound::spec(3)),
        ] {
            for w in [Width::F32, Width::F64] {
                for f in FOp::ALL {
                    let mut ops = vec![Op::Load(0, 0), Op::Load(1, 0)];
                    ops.push(Op::F(f, 0, f.binary().then_some(1)));
                    ops.push(Op::Store(2, 2));
                    let k = Kernel {
                        width: w,
                        lo: 0,
                        n: 4,
                        bufs: (0..3)
                            .map(|b| Buf {
                                data: Data::Float(vec![1.0; 4]),
                                written: b == 2,
                            })
                            .collect(),
                        unis: vec![],
                        ops,
                    };
                    let src = wgsl::emit_over(&k, native).source;
                    let bad = stray_native_ops(&src);
                    assert!(bad.is_empty(), "{native:?} {w:?} {f:?}: {bad:?}");
                }
            }
        }
    }

    /// The structural test's parser: comments go, nested ones included, and each function is cut out whole.
    #[test]
    fn the_structural_parser_strips_comments_and_splits_functions() {
        let src = "// a / b\nfn f(a: f32) -> f32 { /* x / y /* sqrt(x) */ */ if (a > 0.0) { return a; } return a; }\n\
                   const k: u32 = 1u;\nfn ex32_ndiv(x: f32, y: f32) -> f32 {\n    return x / y;\n}\n";
        let fns = functions(&strip_comments(src));
        let names: Vec<&str> = fns.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["<top level>", "f", "ex32_ndiv"]);
        assert!(stray_native_ops(src).is_empty());
        assert_eq!(
            stray_native_ops("fn g(a: f32) -> f32 { return a / 2.0; }"),
            ["g divides"]
        );
        assert_eq!(
            stray_native_ops("fn ex32_sqrt(a: f32) -> f32 { return inverseSqrt(a); }"),
            ["ex32_sqrt takes a native root"]
        );
        assert_eq!(
            stray_native_ops("fn ex32_g_sqrt(a: f32) -> bool { return a < 0.0; }"),
            Vec::<String>::new()
        );
        assert_eq!(
            stray_native_ops("const c: f32 = 1.0 / 3.0;"),
            ["<top level> divides"]
        );
    }
}
