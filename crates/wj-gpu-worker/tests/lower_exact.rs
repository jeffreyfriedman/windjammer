//! The exact lowering on a real `wj_gpu` device (design `interp-gpu-offload-a1.md` §5 S1): for every float op at
//! both widths, a hard-case corpus plus 2^20 random lanes (random bit patterns and normal-range values). Every lane
//! the device answers must be bit-equal to `kir::eval_lane`, and the flagged set must equal the specification's
//! guards exactly (no lane missed, none extra).
//!
//! CI runs it on lavapipe (`--features software-adapter-for-tests`, debug); a GPU machine runs it with
//! `--features device`. `WJ_REQUIRE_GPU=1` turns a missing adapter, or an adapter without f64 + int64, into a failure.

use wj_gpu_worker::caps::Caps;
use wj_gpu_worker::kir::{
    self, Bound, Buf, CmpOp, Data, EvalMode, FOp, Guards, Kernel, Native, Op, Uni, Width,
};
use wj_gpu_worker::lower::{self, Lowered, Refused};

fn required() -> bool {
    matches!(
        std::env::var("WJ_REQUIRE_GPU").as_deref(),
        Ok("1") | Ok("true")
    )
}

fn device() -> Option<wj_gpu::Device> {
    #[cfg(feature = "software-adapter-for-tests")]
    let opened = wj_gpu::Device::open_allowing_software();
    #[cfg(not(feature = "software-adapter-for-tests"))]
    let opened = wj_gpu::Device::open();
    match opened {
        Ok(d) => {
            let c = d.caps();
            eprintln!(
                "adapter: {} (shader_f64 {}, shader_int64 {})",
                d.adapter_name(),
                c.shader_f64,
                c.shader_int64
            );
            Some(d)
        }
        Err(e) => {
            assert!(!required(), "WJ_REQUIRE_GPU=1 but no usable adapter: {e}");
            eprintln!("SKIP (no adapter): {e}");
            None
        }
    }
}

/// Whether this device can run width `w`; with WJ_REQUIRE_GPU=1 it must.
fn runs(d: &wj_gpu::Device, w: Width) -> bool {
    let c = d.caps();
    let ok = w == Width::F32 || (c.shader_f64 && c.shader_int64);
    if !ok {
        assert!(
            !required(),
            "WJ_REQUIRE_GPU=1 but the adapter has no shader-f64 + shader-int64 for {w:?} kernels"
        );
        eprintln!("SKIP {w:?}: adapter lacks shader-f64 or shader-int64");
    }
    ok
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

fn from_bits(w: Width, b: u64) -> f64 {
    match w {
        Width::F32 => f32::from_bits(b as u32) as f64,
        Width::F64 => f64::from_bits(b),
    }
}

fn ulp_step(w: Width, x: f64, d: i64) -> f64 {
    from_bits(
        w,
        (kir::bits_at(w, x) as i64).wrapping_add(d) as u64
            & if w == Width::F32 {
                0xFFFF_FFFF
            } else {
                u64::MAX
            },
    )
}

/// A normal value with unbiased exponent in `[lo, hi]`, random sign and fraction.
fn normal(r: &mut Rng, w: Width, lo: i32, hi: i32) -> f64 {
    let x = r.next();
    let e = lo + (x % (hi - lo + 1) as u64) as i32;
    match w {
        Width::F32 => {
            f32::from_bits(((x >> 32) as u32 & 0x807F_FFFF) | (((e + 127) as u32) << 23)) as f64
        }
        Width::F64 => {
            f64::from_bits((r.next() & 0x800F_FFFF_FFFF_FFFF) | (((e + 1023) as u64) << 52))
        }
    }
}

/// Hand-picked operand pairs: signed zeros, subnormals, infinities, NaN, the normal-range and window edges, exact
/// and near-exact quotients and squares, round-half cases, cancellation into the subnormal range, and products at
/// the underflow guard's edge, and the divisions a reciprocal-based native division is likeliest to round wrong.
fn hard_cases(w: Width, r: &mut Rng) -> Vec<(f64, f64)> {
    let (mn, mx, den, inf, nan, bias, mbits) = match w {
        Width::F32 => (
            f32::MIN_POSITIVE as f64,
            f32::MAX as f64,
            f32::from_bits(1) as f64,
            f64::INFINITY,
            f64::NAN,
            127,
            23,
        ),
        Width::F64 => (
            f64::MIN_POSITIVE,
            f64::MAX,
            f64::from_bits(1),
            f64::INFINITY,
            f64::NAN,
            1023,
            52,
        ),
    };
    let p2 = |e: i32| from_bits(w, ((e + bias) as u64) << mbits);
    let (wlo, whi) = kir::window(w);
    let mut vals = vec![
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        -0.5,
        1.5,
        -1.5,
        2.5,
        -2.5,
        3.0,
        0.1,
        1.0 / 3.0,
        mn,
        -mn,
        mx,
        -mx,
        den,
        -den,
        inf,
        -inf,
        nan,
    ];
    for e in [
        wlo - 1,
        wlo,
        wlo + 1,
        whi - 1,
        whi,
        whi + 1,
        -bias + 1,
        bias,
        mbits,
        mbits + 1,
        mbits - 1,
    ] {
        vals.push(p2(e));
        vals.push(ulp_step(w, p2(e), 1));
        vals.push(ulp_step(w, p2(e), -1));
        vals.push(-p2(e) * 1.5);
    }
    // Fractions all ones or nearly empty: the divisors and dividends a reciprocal-based division rounds worst.
    for e in [0, 1, wlo / 2, whi / 2] {
        vals.push(ulp_step(w, p2(e + 1), -1));
        vals.push(ulp_step(w, p2(e), 1));
    }
    let vals: Vec<f64> = vals
        .into_iter()
        .map(|x| from_bits(w, kir::bits_at(w, x)))
        .collect();
    let mut out = Vec::new();
    for a in &vals {
        for b in &vals {
            out.push((*a, *b));
        }
    }
    let f = |o: FOp, a: f64, b: f64| kir::fop_ref(w, o, a, b);
    for _ in 0..4096 {
        // Quotients next to a rounding boundary.
        let (b, q) = (normal(r, w, -30, 30), normal(r, w, -30, 30));
        let p = f(FOp::Mul, b, q);
        for d in [-1, 0, 1] {
            out.push((ulp_step(w, p, d), b));
        }
        // Squares and near squares.
        let s = f(FOp::Mul, q, q).abs();
        for d in [-1, 0, 1] {
            out.push((ulp_step(w, s, d), 0.0));
        }
        // Halves for round, cancellation for add and sub.
        let t = f(FOp::Trunc, q * 64.0, 0.0);
        out.push((f(FOp::Add, t, 0.5), f(FOp::Sub, t, 0.5)));
        let c = mn * (1.0 + (r.next() % 1024) as f64 / 1024.0);
        let c = from_bits(w, kir::bits_at(w, c));
        out.push((c, -mn));
        out.push((c, mn));
        // Products whose exponents sum near the underflow guard's edge.
        let ea = -(bias / 2) + (r.next() % 8) as i32 - 4;
        let x = normal(r, w, ea, ea);
        let eb = -bias + 2 - ea + (r.next() % 5) as i32 - 2;
        let y = normal(r, w, eb, -bias + 4 - ea);
        out.push((x, y));
    }
    for _ in 0..1024 {
        // Quotients next to a rounding boundary with the divisor or the quotient at an edge of the residual window,
        // where a reciprocal of the divisor is near the subnormal or overflow range.
        let edges = [
            (whi - 4, whi, -4, 4),
            (wlo, wlo + 4, -4, 4),
            (whi - 4, whi, wlo, wlo + 4),
            (wlo, wlo + 4, whi - 4, whi),
        ];
        for (bl, bh, ql, qh) in edges {
            let (b, q) = (normal(r, w, bl, bh), normal(r, w, ql, qh));
            let p = f(FOp::Mul, b, q);
            for d in [-1, 0, 1] {
                out.push((ulp_step(w, p, d), b));
            }
        }
    }
    out
}

/// `n` operand pairs: the hard cases, then halves of random bit patterns and normal-range values.
fn operands(w: Width, n: usize, seed: u64) -> (Vec<f64>, Vec<f64>) {
    let mut r = Rng(seed);
    let mut pairs = hard_cases(w, &mut r);
    pairs.truncate(n / 2);
    while pairs.len() < n {
        if pairs.len() % 2 == 0 {
            let (x, y) = (r.next(), r.next());
            pairs.push((from_bits(w, x), from_bits(w, y)));
        } else {
            let (lo, hi) = kir::window(w);
            pairs.push((
                normal(&mut r, w, lo / 2, hi / 2),
                normal(&mut r, w, lo / 2, hi / 2),
            ));
        }
    }
    pairs.into_iter().unzip()
}

/// `out = a op b` (or `op a`), one lane per pair.
fn op_kernel(w: Width, f: FOp, a: Vec<f64>, b: Vec<f64>) -> Kernel {
    let n = a.len();
    let mut ops = vec![Op::Load(0, 0)];
    if f.binary() {
        ops.push(Op::Load(1, 0));
        ops.push(Op::F(f, 0, Some(1)));
        ops.push(Op::Store(2, 2));
    } else {
        ops.push(Op::F(f, 0, None));
        ops.push(Op::Store(2, 1));
    }
    Kernel {
        width: w,
        lo: 0,
        n: n as u32,
        bufs: vec![
            Buf {
                data: Data::Float(a),
                written: false,
            },
            Buf {
                data: Data::Float(b),
                written: false,
            },
            Buf {
                data: Data::Float(vec![-7.0; n]),
                written: true,
            },
        ],
        unis: vec![],
        ops,
    }
}

/// The oracle: written buffers' lanes and the flagged lanes under the specification's guards.
fn oracle(k: &Kernel) -> (Vec<Vec<f64>>, Vec<u32>) {
    let mut out = kir::outputs(k);
    let mut s = kir::scratch();
    let mode = EvalMode {
        guards: Guards::Spec,
        ..EvalMode::default()
    };
    let flags: Vec<u32> = (0..k.n)
        .filter(|l| kir::eval_lane(k, *l, &mut out, mode, &mut s))
        .collect();
    let (lo, hi) = (k.lo as usize, k.lo as usize + k.n as usize);
    let outs = k
        .bufs
        .iter()
        .zip(out)
        .filter(|(b, _)| b.written)
        .map(|(_, v)| v[lo..hi].to_vec())
        .collect();
    (outs, flags)
}

fn check(d: &mut wj_gpu::Device, k: &Kernel, what: &str) -> Lowered {
    check_over(d, k, what, Native::Exact)
}

/// `check` with the shader's native division replaced by the model of `native` (`lower::run_over`).
fn check_over(d: &mut wj_gpu::Device, k: &Kernel, what: &str, native: Native) -> Lowered {
    kir::validate(k, &Caps::default()).unwrap_or_else(|e| panic!("{what}: invalid kernel: {e:?}"));
    let got = lower::run_over(d, k, Some(k.n), native).unwrap_or_else(|e| panic!("{what}: {e}"));
    let (want, flags) = oracle(k);
    assert_eq!(got.flagged as usize, flags.len(), "{what}: flagged count");
    if got.flags != flags {
        let extra: Vec<_> = got
            .flags
            .iter()
            .filter(|l| !flags.contains(l))
            .take(8)
            .collect();
        let missed: Vec<_> = flags
            .iter()
            .filter(|l| !got.flags.contains(l))
            .take(8)
            .collect();
        panic!("{what}: flagged set differs: extra {extra:?}, missed {missed:?}");
    }
    assert_eq!(got.outs.len(), want.len());
    let mut bad = Vec::new();
    for (g, w) in got.outs.iter().zip(&want) {
        for (l, (x, y)) in g.iter().zip(w).enumerate() {
            if kir::bits_at(k.width, *x) != kir::bits_at(k.width, *y) {
                bad.push(format!(
                    "lane {l}: got {x:e} ({:#x}), want {y:e} ({:#x})",
                    kir::bits_at(k.width, *x),
                    kir::bits_at(k.width, *y)
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{what}: {} lanes differ, first: {:#?}",
        bad.len(),
        &bad[..bad.len().min(8)]
    );
    got
}

const LANES: usize = 1 << 20;

#[test]
fn every_op_is_bit_exact_or_flagged_at_both_widths() {
    let Some(mut d) = device() else { return };
    for w in [Width::F32, Width::F64] {
        if !runs(&d, w) {
            continue;
        }
        for (i, f) in FOp::ALL.iter().enumerate() {
            let (a, b) = operands(w, LANES, 0x5EED_0000 + i as u64 * 7 + w as u64);
            let k = op_kernel(w, *f, a, b);
            let got = check(&mut d, &k, &format!("{w:?} {f:?}"));
            let answered = k.n - got.flagged;
            assert!(
                answered as usize > LANES / 4,
                "{w:?} {f:?}: only {answered} of {LANES} lanes answered on the device"
            );
            eprintln!(
                "{w:?} {f:?}: {answered} of {LANES} lanes answered, {} flagged",
                got.flagged
            );
        }
    }
}

/// Division and square root again, over a modeled inexact native division (`Native::Div25Ulp`: 4 in 5 quotients 1 or
/// 2 ULP off, as the fake device models it). A real device may divide like that: WGSL allows 2.5 ULP for f32, and for
/// f64 neither WGSL nor Vulkan requires a correctly rounded division. A device whose own division is correctly
/// rounded (lavapipe, the T4 at f64) cannot tell a lowering that skips the residual repair from one that does it; this
/// test can, on any adapter, so the `lowerdivnaive` mutants die everywhere.
#[test]
fn every_op_that_divides_is_bit_exact_over_an_inexact_native_division() {
    let Some(mut d) = device() else { return };
    for w in [Width::F32, Width::F64] {
        if !runs(&d, w) {
            continue;
        }
        for (i, f) in [FOp::Div, FOp::Sqrt].iter().enumerate() {
            let (a, b) = operands(w, LANES, 0x5EED_D1F0 + i as u64 * 7 + w as u64);
            let k = op_kernel(w, *f, a, b);
            let got = check_over(
                &mut d,
                &k,
                &format!("{w:?} {f:?} over Div25Ulp"),
                Native::Div25Ulp,
            );
            let answered = k.n - got.flagged;
            assert!(
                answered as usize > LANES / 4,
                "{w:?} {f:?}: only {answered} of {LANES} lanes answered on the device"
            );
            eprintln!(
                "{w:?} {f:?} over Div25Ulp: {answered} of {LANES} lanes answered, {} flagged",
                got.flagged
            );
        }
    }
}

/// Division and square root again, over native ops wrong by anything the specs allow (`Native::Bounded` at
/// `Bound::spec`: division 2.5 ULP, WGSL §"Floating Point Accuracy" and Vulkan `spirvenv-precision-core-table`;
/// square root inherited from 1.0 / inverseSqrt, at most 9.01 ULP, modeled as 10; a ULP measured at single precision
/// at both widths, Vulkan `spirvenv-precision-operation`). Each seed picks a different error for every call, from
/// the lowest float the bound allows to the highest, so the residual steps are proven against the bound itself, not
/// one device's errors, on any adapter.
#[test]
fn every_op_that_divides_is_bit_exact_over_native_errors_at_the_spec_bound() {
    let Some(mut d) = device() else { return };
    const N: usize = LANES / 4;
    for w in [Width::F32, Width::F64] {
        if !runs(&d, w) {
            continue;
        }
        for seed in [1, 2, 0x5EED_B0B0] {
            let native = Native::Bounded(Bound::spec(seed));
            for (i, f) in [FOp::Div, FOp::Sqrt].iter().enumerate() {
                let (a, b) = operands(
                    w,
                    N,
                    0x5EED_B0D0 + seed as u64 * 13 + i as u64 * 7 + w as u64,
                );
                let k = op_kernel(w, *f, a, b);
                let got = check_over(&mut d, &k, &format!("{w:?} {f:?} over {native:?}"), native);
                let answered = k.n - got.flagged;
                assert!(
                    answered as usize > N / 4,
                    "{w:?} {f:?}: only {answered} of {N} lanes answered on the device"
                );
                eprintln!(
                    "{w:?} {f:?} over {native:?}: {answered} of {N} lanes answered, {} flagged",
                    got.flagged
                );
            }
        }
    }
}

/// Every non-float op, uniforms, constants, a store read back, two written buffers and `lo > 0`.
fn mixed(w: Width, n: usize, lo: i64) -> Kernel {
    let r = |x: f64| from_bits(w, kir::bits_at(w, x));
    let total = lo as usize + n + 2;
    let a: Vec<f64> = (0..total).map(|i| r((i as f64 - 40.0) * 0.37)).collect();
    let ints: Vec<i64> = (0..total).map(|i| (i as i64 * 7919) % 23 - 11).collect();
    let ops = vec![
        Op::Load(0, 1),                    // 0 F
        Op::LoadInt(1, 1),                 // 1 I
        Op::UniF(0),                       // 2 F
        Op::UniI(1),                       // 3 I
        Op::UniB(2),                       // 4 B
        Op::Len(0),                        // 5 I
        Op::ConstF(0.75),                  // 6 F
        Op::ConstI(3),                     // 7 I
        Op::ConstB(false),                 // 8 B
        Op::Counter(-2),                   // 9 I
        Op::Lane(5),                       // 10 F
        Op::F(FOp::Mul, 0, Some(2)),       // 11
        Op::F(FOp::Add, 11, Some(10)),     // 12
        Op::Cmp(CmpOp::Lt, 1, 3),          // 13
        Op::Cmp(CmpOp::Ge, 9, 7),          // 14
        Op::Cmp(CmpOp::Eq, 4, 8),          // 15
        Op::And(13, 14),                   // 16
        Op::Or(16, 15),                    // 17
        Op::Not(17),                       // 18
        Op::Select(18, 12, 6),             // 19
        Op::Select(13, 1, 5),              // 20 I
        Op::Cmp(CmpOp::Ne, 20, 5),         // 21
        Op::F(FOp::Div, 19, Some(2)),      // 22
        Op::Store(2, 22),                  // 23
        Op::Load(2, 0),                    // 24 (the value just stored)
        Op::F(FOp::Abs, 24, None),         // 25
        Op::F(FOp::Sqrt, 25, None),        // 26
        Op::Select(21, 26, 24),            // 27
        Op::Store(3, 27),                  // 28
        Op::Cmp(CmpOp::Le, 0, 6),          // 29
        Op::Select(29, 0, 6),              // 30
        Op::F(FOp::Min, 30, Some(2)),      // 31
        Op::F(FOp::Max, 31, Some(10)),     // 32
        Op::F(FOp::Copysign, 32, Some(0)), // 33
        Op::F(FOp::Round, 33, None),       // 34
        Op::Cmp(CmpOp::Gt, 9, 3),          // 35
        Op::Cmp(CmpOp::Le, 3, 9),          // 36
        Op::And(35, 36),                   // 37
        Op::Select(37, 34, 22),            // 38
        Op::Store(2, 38),                  // 39
    ];
    Kernel {
        width: w,
        lo,
        n: n as u32,
        bufs: vec![
            Buf {
                data: Data::Float(a),
                written: false,
            },
            Buf {
                data: Data::Int(ints),
                written: false,
            },
            Buf {
                data: Data::Float(vec![r(9.5); total]),
                written: true,
            },
            Buf {
                data: Data::Float(vec![r(-3.25); total]),
                written: true,
            },
        ],
        unis: vec![Uni::F(r(2.5)), Uni::I(-7), Uni::B(true)],
        ops,
    }
}

#[test]
fn every_other_op_and_binding_shape() {
    let Some(mut d) = device() else { return };
    for w in [Width::F32, Width::F64] {
        if runs(&d, w) {
            check(&mut d, &mixed(w, 5000, 37), &format!("{w:?} mixed"));
        }
    }
}

/// `(i + off) as F` for negative lane numbers, across 2^32, and across the last exact integer of each width on both
/// sides (past it the lane is flagged).
#[test]
fn lane_numbers_convert_exactly_on_both_sides_of_zero() {
    let Some(mut d) = device() else { return };
    let n = 200usize;
    for w in [Width::F32, Width::F64] {
        if !runs(&d, w) {
            continue;
        }
        let lim = kir::lane_limit(w);
        for center in [0, 1 << 23, -(1 << 23), 1 << 32, -(1 << 32), lim, -lim] {
            let off = center - n as i64 / 2;
            let k = Kernel {
                width: w,
                lo: 0,
                n: n as u32,
                bufs: vec![Buf {
                    data: Data::Float(vec![0.5; n]),
                    written: true,
                }],
                unis: vec![],
                ops: vec![Op::Lane(off), Op::Store(0, 0)],
            };
            let got = check(&mut d, &k, &format!("{w:?} lanes around {center}"));
            let flagged = (0..n as i64).filter(|i| (i + off).abs() > lim).count();
            assert_eq!(got.flagged as usize, flagged, "{w:?} lanes around {center}");
        }
    }
}

/// A lane count past one grid axis (65535 workgroups of 64) takes the 2D grid; every lane is still computed once: the
/// kernel adds to what it stores into, so a lane computed twice shows.
#[test]
fn a_launch_past_one_grid_axis_uses_the_second() {
    let Some(mut d) = device() else { return };
    let n = lower::MAX_GROUPS_PER_AXIS as usize * 64 + 4099;
    assert!(lower::grid(n as u32)[1] > 1);
    let a: Vec<f64> = (0..n).map(|i| (i % 1000) as f32 as f64 + 0.25).collect();
    let k = Kernel {
        width: Width::F32,
        lo: 0,
        n: n as u32,
        bufs: vec![
            Buf {
                data: Data::Float(a),
                written: false,
            },
            Buf {
                data: Data::Float(vec![1.0; n]),
                written: true,
            },
        ],
        unis: vec![],
        ops: vec![
            Op::Load(0, 0),
            Op::Lane(0),
            Op::F(FOp::Add, 0, Some(1)),
            Op::Load(1, 0),
            Op::F(FOp::Add, 2, Some(3)),
            Op::Store(1, 4),
        ],
    };
    let got = check(&mut d, &k, "2D grid");
    assert_eq!(got.flagged, 0);
}

/// More flagged lanes than the list holds: the count is exact, the list holds `cap` distinct in-range lanes.
#[test]
fn the_flag_list_is_capped_and_the_count_is_not() {
    let Some(mut d) = device() else { return };
    let n = 1000usize;
    let k = Kernel {
        width: Width::F32,
        lo: 0,
        n: n as u32,
        bufs: vec![
            Buf {
                data: Data::Float(
                    (0..n)
                        .map(|i| if i % 3 == 0 { 1.0 } else { f64::NAN })
                        .collect(),
                ),
                written: false,
            },
            Buf {
                data: Data::Float(vec![0.0; n]),
                written: true,
            },
        ],
        unis: vec![],
        ops: vec![Op::Load(0, 0), Op::Store(1, 0)],
    };
    let cap = lower::default_flag_cap(k.n);
    let got = lower::run(&mut d, &k, None).expect("run");
    let want = (0..n).filter(|i| i % 3 != 0).count() as u32;
    assert_eq!(got.flagged, want);
    assert_eq!(got.flags.len(), cap as usize);
    let mut f = got.flags.clone();
    f.dedup();
    assert_eq!(f.len(), cap as usize, "listed lanes are distinct");
    assert!(
        f.iter().all(|l| *l % 3 != 0 && (*l as usize) < n),
        "listed lanes are flagged lanes"
    );
    for (l, x) in got.outs[0].iter().enumerate() {
        if l % 3 == 0 {
            assert_eq!(*x, 1.0);
        } else {
            assert_eq!(*x, 0.0, "a flagged lane writes nothing");
        }
    }
}

/// A kernel the device cannot hold is refused before anything is built.
#[test]
fn binding_limits_refuse_before_building() {
    let Some(mut d) = device() else { return };
    let max = d.caps().max_storage_buffers_per_shader_stage as usize;
    if max > 64 {
        eprintln!("SKIP: {max} storage buffers per stage is past what a kernel may declare");
        return;
    }
    let nb = max - 1;
    let mut ops: Vec<Op> = (0..nb as u32 - 1).map(|b| Op::Load(b, 0)).collect();
    ops.push(Op::Store(nb as u32 - 1, 0));
    let k = Kernel {
        width: Width::F32,
        lo: 0,
        n: 4,
        bufs: (0..nb)
            .map(|b| Buf {
                data: Data::Float(vec![1.0; 4]),
                written: b == nb - 1,
            })
            .collect(),
        unis: vec![],
        ops,
    };
    match lower::run(&mut d, &k, None) {
        Err(Refused::TooManyBuffers { needed, max: m }) => {
            assert_eq!((needed, m), (max as u32 + 1, max as u32))
        }
        other => panic!("expected TooManyBuffers, got {other:?}"),
    }
}
