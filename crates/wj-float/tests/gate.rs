//! The S0-1 gate: wj-float against the independent reference in `common`, bit for bit.
//! Exhaustive over every f16, bf16 and f8 pattern for widening and round trips; every midpoint (and its neighbors)
//! for narrowing; f16 sqrt over every pattern; f16 and bf16 binary operations on the edge corpus crossed with
//! itself, the edge corpus crossed with every pattern for a few operands, and seeded random pairs.
//! Mutants that must turn it red: scripts/verify-wj-float-mutations.sh.

mod common;

use common::{
    edge_corpus, nan_to_f32_bits, nan_to_f64_bits, Oracle, Rng, Spec, BF16, E4M3, E5M2, F16, MODES,
};
use wj_float::{Bf16, Rounding, F16 as Half, F8E4M3, F8E5M2};

fn check(what: &str, input: impl std::fmt::Debug, got: u64, want: u64, failures: &mut Vec<String>) {
    if got != want && failures.len() < 20 {
        failures.push(format!("{what} {input:?}: got {got:#x}, want {want:#x}"));
    }
}

fn finish(failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{} mismatches (first 20):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Widening to f32 and f64 must be exact (non-NaN) and follow the NaN rule (NaN), for every pattern.
fn widen_exhaustive(s: Spec, to_f32: impl Fn(u32) -> f32, to_f64: impl Fn(u32) -> f64) {
    let mut failures = Vec::new();
    for b in 0..s.count() {
        let (w32, w64) = (to_f32(b).to_bits() as u64, to_f64(b).to_bits());
        if s.is_nan(b) {
            check(
                "to_f32 NaN",
                b,
                w32,
                nan_to_f32_bits(s, b) as u64,
                &mut failures,
            );
            check("to_f64 NaN", b, w64, nan_to_f64_bits(s, b), &mut failures);
        } else {
            let v = s.decode(b);
            check("to_f32", b, w32, (v as f32).to_bits() as u64, &mut failures);
            check("to_f64", b, w64, v.to_bits(), &mut failures);
        }
    }
    finish(failures);
}

/// Narrowing a widened value back gives the same bits under every rounding (NaN: the quieted pattern).
fn round_trip_exhaustive(
    s: Spec,
    to_f32: impl Fn(u32) -> f32,
    from_f32: impl Fn(f32, Rounding) -> u32,
    to_f64: impl Fn(u32) -> f64,
    from_f64: impl Fn(f64, Rounding) -> u32,
) {
    let mut failures = Vec::new();
    for b in 0..s.count() {
        let want = if s.is_nan(b) { s.quiet(b) } else { b } as u64;
        for mode in MODES {
            check(
                "via f32",
                (b, mode),
                from_f32(to_f32(b), mode) as u64,
                want,
                &mut failures,
            );
            check(
                "via f64",
                (b, mode),
                from_f64(to_f64(b), mode) as u64,
                want,
                &mut failures,
            );
        }
    }
    finish(failures);
}

/// Every midpoint between adjacent values of the format, the values beside it, and both neighbors themselves,
/// in both signs: each narrowed with every rounding and compared with the reference.
fn midpoints_f32(s: Spec, from_f32: impl Fn(f32, Rounding) -> u32) {
    let oracle = Oracle::new(s);
    let t = s.table();
    let mut failures = Vec::new();
    let mut rng = Rng::new(0x5EED_0001);
    for w in t.windows(2) {
        let (lo, hi) = (w[0].0 as f32, w[1].0 as f32);
        let mid = ((w[0].0 + w[1].0) / 2.0) as f32;
        for x in [
            lo,
            lo.next_up(),
            mid.next_down(),
            mid,
            mid.next_up(),
            hi.next_down(),
        ] {
            for x in [x, -x] {
                for mode in MODES
                    .into_iter()
                    .chain([Rounding::Stochastic(rng.next_u32())])
                {
                    let want = oracle.round(x as f64, mode);
                    check(
                        "from_f32",
                        (x, mode),
                        from_f32(x, mode) as u64,
                        want as u64,
                        &mut failures,
                    );
                }
            }
        }
    }
    finish(failures);
}

fn midpoints_f64(s: Spec, from_f64: impl Fn(f64, Rounding) -> u32) {
    let oracle = Oracle::new(s);
    let t = s.table();
    let mut failures = Vec::new();
    let mut rng = Rng::new(0x5EED_0002);
    for w in t.windows(2) {
        let (lo, hi) = (w[0].0, w[1].0);
        let mid = (lo + hi) / 2.0;
        for x in [
            lo,
            lo.next_up(),
            mid.next_down(),
            mid,
            mid.next_up(),
            hi.next_down(),
        ] {
            for x in [x, -x] {
                for mode in MODES
                    .into_iter()
                    .chain([Rounding::Stochastic(rng.next_u32())])
                {
                    let want = oracle.round(x, mode);
                    check(
                        "from_f64",
                        (x, mode),
                        from_f64(x, mode) as u64,
                        want as u64,
                        &mut failures,
                    );
                }
            }
        }
    }
    finish(failures);
}

// ---------------------------------------------------------------------------------------------------------------
// f16 conversions
// ---------------------------------------------------------------------------------------------------------------

fn h(b: u32) -> Half {
    Half::from_bits(b as u16)
}

#[test]
fn f16_widening_exhaustive() {
    widen_exhaustive(F16, |b| h(b).to_f32(), |b| h(b).to_f64());
}

#[test]
fn f16_round_trip_exhaustive() {
    round_trip_exhaustive(
        F16,
        |b| h(b).to_f32(),
        |x, m| Half::from_f32(x, m).to_bits() as u32,
        |b| h(b).to_f64(),
        |x, m| Half::from_f64(x, m).to_bits() as u32,
    );
}

/// Required mutant `half-away`: f32 -> f16 rounding ties away from zero instead of to even.
#[test]
fn f32_to_f16_every_midpoint_and_neighbor() {
    midpoints_f32(F16, |x, m| Half::from_f32(x, m).to_bits() as u32);
}

/// From f64 directly, with one rounding: `mid.next_up()` must round up, where going through f32 would land on the
/// midpoint and round to even.
#[test]
fn f64_to_f16_every_midpoint_and_neighbor() {
    midpoints_f64(F16, |x, m| Half::from_f64(x, m).to_bits() as u32);
}

#[test]
fn f64_to_f16_is_one_rounding_not_two() {
    // 1 + 2^-11 is the midpoint of 1 and 1 + 2^-10; 1 + 2^-11 + 2^-40 is above it, but rounds to the midpoint in f32.
    let x = 1.0 + common::pow2(-11) + common::pow2(-40);
    assert_eq!(Half::from_f64(x, Rounding::NearestEven).to_bits(), 0x3C01);
    assert_eq!(
        Half::from_f32(x as f32, Rounding::NearestEven).to_bits(),
        0x3C00
    );
}

/// Random f32 patterns (every class, both signs) with random bits, against the reference; exact values given the
/// bits 0 must not move.
#[test]
fn f32_to_f16_stochastic_matches_reference() {
    let oracle = Oracle::new(F16);
    let mut rng = Rng::new(0x5EED_0003);
    let mut failures = Vec::new();
    for _ in 0..200_000 {
        let x = f32::from_bits(rng.next_u32());
        let mode = Rounding::Stochastic(rng.next_u32());
        let got = Half::from_f32(x, mode).to_bits() as u64;
        let want = if x.is_nan() {
            F16.quiet(((x.to_bits() >> 16) & 0x8000) | 0x7C00 | ((x.to_bits() >> 13) & 0x3FF))
        } else {
            oracle.round(x as f64, mode)
        };
        check("stochastic", (x, mode), got, want as u64, &mut failures);
    }
    for b in 0..F16.count() {
        if F16.is_nan(b) {
            continue;
        }
        let x = h(b).to_f32();
        for r in [0, 1, u32::MAX] {
            check(
                "exact stays",
                (b, r),
                Half::from_f32(x, Rounding::Stochastic(r)).to_bits() as u64,
                b as u64,
                &mut failures,
            );
        }
    }
    // Halfway between 1 and 1 + 2^-10: rounds up exactly when the bits are below 2^31.
    let mid = 1.0f32 + 2f32.powi(-11);
    for (r, want) in [
        (0, 0x3C01),
        (0x7FFF_FFFF, 0x3C01),
        (0x8000_0000, 0x3C00),
        (u32::MAX, 0x3C00),
    ] {
        check(
            "halfway",
            r,
            Half::from_f32(mid, Rounding::Stochastic(r)).to_bits() as u64,
            want,
            &mut failures,
        );
    }
    finish(failures);
}

/// Required mutant `flush-subnormals`: subnormal results flushed to zero.
#[test]
fn f16_subnormals_are_preserved() {
    let mut failures = Vec::new();
    for m in 1..0x400u32 {
        for sign in [0, 0x8000] {
            let b = sign | m;
            let x = F16.decode(b);
            check(
                "from_f64 subnormal",
                b,
                Half::from_f64(x, Rounding::NearestEven).to_bits() as u64,
                b as u64,
                &mut failures,
            );
            check(
                "from_f32 subnormal",
                b,
                Half::from_f32(x as f32, Rounding::TowardZero).to_bits() as u64,
                b as u64,
                &mut failures,
            );
        }
    }
    // Arithmetic into the subnormal range.
    let tiny = Half::MIN_POSITIVE; // 2^-14
    let half = Half::from_f32(0.5, Rounding::NearestEven);
    check(
        "2^-14 * 0.5",
        0,
        (tiny * half).to_bits() as u64,
        0x0200,
        &mut failures,
    );
    check(
        "2^-14 / 4",
        0,
        (tiny / Half::from_f32(4.0, Rounding::NearestEven)).to_bits() as u64,
        0x0100,
        &mut failures,
    );
    check(
        "2^-14 - 2^-24",
        0,
        (tiny - Half::MIN_POSITIVE_SUBNORMAL).to_bits() as u64,
        0x03FF,
        &mut failures,
    );
    check(
        "sqrt(2^-24)",
        0,
        Half::MIN_POSITIVE_SUBNORMAL.sqrt().to_bits() as u64,
        0x0C00,
        &mut failures,
    );
    check(
        "2^-24 * 0.5 ties to even 0",
        0,
        (Half::MIN_POSITIVE_SUBNORMAL * half).to_bits() as u64,
        0x0000,
        &mut failures,
    );
    check(
        "3*2^-24 * 0.5 ties to even 2",
        0,
        (h(3) * half).to_bits() as u64,
        0x0002,
        &mut failures,
    );
    finish(failures);
}

#[test]
fn f16_overflow_by_rounding() {
    let mut failures = Vec::new();
    // 65520 is the midpoint of 65504 and 2^16: ties to even (2^16) overflow to infinity.
    for (x, mode, want) in [
        (65519.0, Rounding::NearestEven, 0x7BFF),
        (65520.0, Rounding::NearestEven, 0x7C00),
        (65520.0, Rounding::TowardZero, 0x7BFF),
        (1e9, Rounding::TowardZero, 0x7BFF),
        (1e9, Rounding::Stochastic(0), 0x7C00),
        (f64::INFINITY, Rounding::TowardZero, 0x7C00),
        (-65520.0, Rounding::NearestEven, 0xFC00),
    ] {
        check(
            "overflow",
            (x, mode),
            Half::from_f64(x, mode).to_bits() as u64,
            want,
            &mut failures,
        );
    }
    finish(failures);
}

// ---------------------------------------------------------------------------------------------------------------
// bf16 and f8 conversions
// ---------------------------------------------------------------------------------------------------------------

fn bf(b: u32) -> Bf16 {
    Bf16::from_bits(b as u16)
}

#[test]
fn bf16_widening_exhaustive() {
    widen_exhaustive(BF16, |b| bf(b).to_f32(), |b| bf(b).to_f64());
}

#[test]
fn bf16_round_trip_exhaustive() {
    round_trip_exhaustive(
        BF16,
        |b| bf(b).to_f32(),
        |x, m| Bf16::from_f32(x, m).to_bits() as u32,
        |b| bf(b).to_f64(),
        |x, m| Bf16::from_f64(x, m).to_bits() as u32,
    );
}

#[test]
fn f32_to_bf16_every_midpoint_and_neighbor() {
    midpoints_f32(BF16, |x, m| Bf16::from_f32(x, m).to_bits() as u32);
}

#[test]
fn f64_to_bf16_every_midpoint_and_neighbor() {
    midpoints_f64(BF16, |x, m| Bf16::from_f64(x, m).to_bits() as u32);
}

/// f16 <-> bf16 for every pattern and rounding: one rounding of the exact value.
#[test]
fn f16_bf16_cross_conversion_exhaustive() {
    let (to_bf, to_h) = (Oracle::new(BF16), Oracle::new(F16));
    let mut failures = Vec::new();
    for b in 0..0x1_0000u32 {
        for mode in MODES {
            let want = if F16.is_nan(b) {
                ((b & 0x8000) | 0x7FC0 | ((b & 0x1FF) >> 3)) as u64
            } else {
                to_bf.round(F16.decode(b), mode) as u64
            };
            check(
                "f16 -> bf16",
                (b, mode),
                Bf16::from_f16(h(b), mode).to_bits() as u64,
                want,
                &mut failures,
            );
            let want = if BF16.is_nan(b) {
                ((b & 0x8000) | 0x7E00 | ((b & 0x3F) << 3)) as u64
            } else {
                to_h.round(BF16.decode(b), mode) as u64
            };
            check(
                "bf16 -> f16",
                (b, mode),
                Half::from_bf16(bf(b), mode).to_bits() as u64,
                want,
                &mut failures,
            );
        }
    }
    finish(failures);
}

fn f8_exhaustive(
    s: Spec,
    to_f32: fn(u8) -> f32,
    to_f64: fn(u8) -> f64,
    to_f16: fn(u8) -> u16,
    from_f32: fn(f32, Rounding) -> u8,
    from_f64: fn(f64, Rounding) -> u8,
    from_f16: fn(u16, Rounding) -> u8,
) {
    widen_exhaustive(s, |b| to_f32(b as u8), |b| to_f64(b as u8));
    round_trip_exhaustive(
        s,
        |b| to_f32(b as u8),
        |x, m| from_f32(x, m) as u32,
        |b| to_f64(b as u8),
        |x, m| from_f64(x, m) as u32,
    );
    midpoints_f32(s, |x, m| from_f32(x, m) as u32);
    midpoints_f64(s, |x, m| from_f64(x, m) as u32);
    let oracle = Oracle::new(s);
    let half_oracle = Oracle::new(F16);
    let mut failures = Vec::new();
    for b in 0..256u32 {
        let want = if s.is_nan(b) {
            let sign = if b & s.sign_bit() != 0 { 0x8000 } else { 0 };
            sign | 0x7E00 | ((b & (s.quiet_bit() - 1)) << (10 - s.man_bits))
        } else {
            half_oracle.round(s.decode(b), Rounding::NearestEven)
        };
        check(
            "to_f16",
            b,
            to_f16(b as u8) as u64,
            want as u64,
            &mut failures,
        );
    }
    // Every f16 pattern stored into the f8 format, every rounding.
    for b in 0..0x1_0000u32 {
        for mode in MODES {
            let want = if F16.is_nan(b) {
                if s.finite_only {
                    (if b & 0x8000 != 0 { s.sign_bit() } else { 0 }) | s.default_nan()
                } else {
                    let sign = if b & 0x8000 != 0 { s.sign_bit() } else { 0 };
                    sign | s.default_nan() | ((b & 0x1FF) >> (10 - s.man_bits))
                }
            } else {
                oracle.round(F16.decode(b), mode)
            };
            check(
                "from_f16",
                (b, mode),
                from_f16(b as u16, mode) as u64,
                want as u64,
                &mut failures,
            );
        }
    }
    finish(failures);
}

#[test]
fn f8_e4m3_exhaustive() {
    f8_exhaustive(
        E4M3,
        |b| F8E4M3::from_bits(b).to_f32(),
        |b| F8E4M3::from_bits(b).to_f64(),
        |b| F8E4M3::from_bits(b).to_f16().to_bits(),
        |x, m| F8E4M3::from_f32(x, m).to_bits(),
        |x, m| F8E4M3::from_f64(x, m).to_bits(),
        |x, m| F8E4M3::from_f16(Half::from_bits(x), m).to_bits(),
    );
    // No infinity: overflow and infinite inputs give NaN; toward zero saturates at 448.
    assert_eq!(
        F8E4M3::from_f32(f32::INFINITY, Rounding::NearestEven).to_bits(),
        0x7F
    );
    assert_eq!(
        F8E4M3::from_f32(f32::NEG_INFINITY, Rounding::TowardZero).to_bits(),
        0xFF
    );
    assert_eq!(
        F8E4M3::from_f32(464.0, Rounding::NearestEven).to_bits(),
        0x7E,
        "464 ties to even 448"
    );
    assert_eq!(
        F8E4M3::from_f32(465.0, Rounding::NearestEven).to_bits(),
        0x7F
    );
    assert_eq!(F8E4M3::from_f32(1e6, Rounding::TowardZero).to_bits(), 0x7E);
}

#[test]
fn f8_e5m2_exhaustive() {
    f8_exhaustive(
        E5M2,
        |b| F8E5M2::from_bits(b).to_f32(),
        |b| F8E5M2::from_bits(b).to_f64(),
        |b| F8E5M2::from_bits(b).to_f16().to_bits(),
        |x, m| F8E5M2::from_f32(x, m).to_bits(),
        |x, m| F8E5M2::from_f64(x, m).to_bits(),
        |x, m| F8E5M2::from_f16(Half::from_bits(x), m).to_bits(),
    );
    // E5M2 is the top byte of f16: widening is a shift.
    for b in 0..=255u8 {
        if !E5M2.is_nan(b as u32) {
            assert_eq!(F8E5M2::from_bits(b).to_f16().to_bits(), (b as u16) << 8);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// f16 arithmetic
// ---------------------------------------------------------------------------------------------------------------

/// Operand pairs: the edge corpus crossed with itself; a few operands crossed with every pattern (both orders);
/// seeded random pairs.
fn pairs(s: Spec, seed: u64, random: usize) -> Vec<(u32, u32)> {
    let corpus = edge_corpus(s);
    let mut out: Vec<(u32, u32)> = corpus
        .iter()
        .flat_map(|&a| corpus.iter().map(move |&b| (a, b)))
        .collect();
    let one = ((1u32 << (s.exp_bits - 1)) - 1) << s.man_bits; // +1.0
    let anchors = [
        0,
        s.sign_bit(),
        one,
        one | s.sign_bit(),
        one + 1,
        1,
        (1 << s.man_bits) | 1,
        s.sign_bit() - 1 - (1 << s.man_bits),
    ];
    for a in anchors {
        for b in 0..s.count() {
            out.push((a, b));
            out.push((b, a));
        }
    }
    let mut rng = Rng::new(seed);
    let mask = s.count() - 1;
    for _ in 0..random {
        let r = rng.next_u64();
        out.push((r as u32 & mask, (r >> 32) as u32 & mask));
    }
    out
}

fn f16_binary(op: fn(Half, Half) -> Half, reference: fn(f64, f64) -> f64, seed: u64) {
    let oracle = Oracle::new(F16);
    let mut failures = Vec::new();
    for (a, b) in pairs(F16, seed, 400_000) {
        let got = op(h(a), h(b)).to_bits() as u64;
        check(
            "f16 op",
            (a, b),
            got,
            oracle.binary(a, b, reference) as u64,
            &mut failures,
        );
    }
    finish(failures);
}

#[test]
fn f16_add_matches_reference() {
    f16_binary(|a, b| a + b, |a, b| a + b, 0xADD);
}

#[test]
fn f16_sub_matches_reference() {
    f16_binary(|a, b| a - b, |a, b| a - b, 0x5B);
}

#[test]
fn f16_mul_matches_reference() {
    f16_binary(|a, b| a * b, |a, b| a * b, 0x307);
}

/// Mutant `div-sticky`: the division remainder no longer reaches the rounding.
#[test]
fn f16_div_matches_reference() {
    f16_binary(|a, b| a / b, |a, b| a / b, 0xD17);
}

#[test]
fn f16_sqrt_exhaustive() {
    let oracle = Oracle::new(F16);
    let mut failures = Vec::new();
    for b in 0..0x1_0000u32 {
        check(
            "sqrt",
            b,
            h(b).sqrt().to_bits() as u64,
            oracle.sqrt(b) as u64,
            &mut failures,
        );
    }
    finish(failures);
}

#[test]
fn f16_min_max_match_reference() {
    let oracle = Oracle::new(F16);
    let mut failures = Vec::new();
    for (a, b) in pairs(F16, 0x313, 100_000) {
        check(
            "min",
            (a, b),
            h(a).min(h(b)).to_bits() as u64,
            oracle.min_max(a, b, false) as u64,
            &mut failures,
        );
        check(
            "max",
            (a, b),
            h(a).max(h(b)).to_bits() as u64,
            oracle.min_max(a, b, true) as u64,
            &mut failures,
        );
    }
    finish(failures);
}

#[test]
fn f16_compare_matches_reference() {
    let mut failures = Vec::new();
    for (a, b) in pairs(F16, 0xC3, 100_000) {
        let (x, y) = (h(a), h(b));
        let want = if F16.is_nan(a) || F16.is_nan(b) {
            None
        } else {
            F16.decode(a).partial_cmp(&F16.decode(b))
        };
        if x.partial_cmp(&y) != want && failures.len() < 20 {
            failures.push(format!(
                "partial_cmp {a:#x} {b:#x}: got {:?}, want {want:?}",
                x.partial_cmp(&y)
            ));
        }
        let ops = [
            (x == y, want == Some(std::cmp::Ordering::Equal)),
            (x < y, want == Some(std::cmp::Ordering::Less)),
            (
                x <= y,
                matches!(
                    want,
                    Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                ),
            ),
            (x != y, want != Some(std::cmp::Ordering::Equal)),
        ];
        for (i, (got, want)) in ops.into_iter().enumerate() {
            check(
                "comparison",
                (a, b, i),
                got as u64,
                want as u64,
                &mut failures,
            );
        }
    }
    finish(failures);
}

#[test]
fn f16_neg_abs_touch_only_the_sign_exhaustive() {
    for b in 0..0x1_0000u32 {
        assert_eq!((-h(b)).to_bits() as u32, b ^ 0x8000, "neg {b:#x}");
        assert_eq!(h(b).abs().to_bits() as u32, b & 0x7FFF, "abs {b:#x}");
    }
}

/// Bits, not values: -0 and +0 compare equal, so every zero result is checked by its pattern.
#[test]
fn f16_signed_zero_results() {
    let (pz, nz, one) = (Half::ZERO, Half::NEG_ZERO, Half::ONE);
    let cases: [(&str, Half, u16); 14] = [
        ("-0 + -0", nz + nz, 0x8000),
        ("-0 + +0", nz + pz, 0x0000),
        ("+0 + -0", pz + nz, 0x0000),
        ("1 + -1", one + -one, 0x0000),
        ("-1 + 1", -one + one, 0x0000),
        ("1 - 1", one - one, 0x0000),
        ("-0 - +0", nz - pz, 0x8000),
        ("+0 - +0", pz - pz, 0x0000),
        ("-0 * 1", nz * one, 0x8000),
        ("-0 * -1", nz * -one, 0x0000),
        ("1 / -inf", one / Half::NEG_INFINITY, 0x8000),
        ("sqrt(-0)", nz.sqrt(), 0x8000),
        ("min(+0, -0)", pz.min(nz), 0x8000),
        ("max(-0, +0)", nz.max(pz), 0x0000),
    ];
    let bad: Vec<String> = cases
        .iter()
        .filter(|(_, got, want)| got.to_bits() != *want)
        .map(|(what, got, want)| format!("{what}: got {:#06x}, want {want:#06x}", got.to_bits()))
        .collect();
    assert!(bad.is_empty(), "signed zero:\n{}", bad.join("\n"));
    // Underflow keeps the sign.
    assert_eq!(
        (-Half::MIN_POSITIVE_SUBNORMAL * Half::from_f32(0.25, Rounding::NearestEven)).to_bits(),
        0x8000
    );
    assert_eq!(
        Half::from_f64(-1e-30, Rounding::NearestEven).to_bits(),
        0x8000
    );
}

/// Mutant `nan-payload`: a NaN operand is replaced by the default NaN instead of propagating.
#[test]
#[allow(clippy::neg_cmp_op_on_partial_ord)] // the negated operators on a NaN are what is under test
fn f16_nan_operands_propagate_first_quieted() {
    let snan = h(0x7C05); // signaling, payload 5
    let qnan_neg = h(0xFE21); // quiet, negative, payload 0x21
    let one = Half::ONE;
    let cases: [(&str, Half, u16); 12] = [
        ("snan + 1", snan + one, 0x7E05),
        ("1 + snan", one + snan, 0x7E05),
        ("qnan- + snan", qnan_neg + snan, 0xFE21),
        ("snan + qnan-", snan + qnan_neg, 0x7E05),
        ("1 - qnan-", one - qnan_neg, 0xFE21),
        ("qnan- * 0", qnan_neg * Half::ZERO, 0xFE21),
        ("inf * snan", Half::INFINITY * snan, 0x7E05),
        ("snan / 0", snan / Half::ZERO, 0x7E05),
        ("sqrt(qnan-)", qnan_neg.sqrt(), 0xFE21),
        ("inf - inf", Half::INFINITY - Half::INFINITY, 0x7E00),
        ("0 * -inf", Half::ZERO * Half::NEG_INFINITY, 0x7E00),
        ("sqrt(-1)", (-one).sqrt(), 0x7E00),
    ];
    let bad: Vec<String> = cases
        .iter()
        .filter(|(_, got, want)| got.to_bits() != *want)
        .map(|(what, got, want)| format!("{what}: got {:#06x}, want {want:#06x}", got.to_bits()))
        .collect();
    assert!(bad.is_empty(), "NaN rules:\n{}", bad.join("\n"));
    // min/max ignore one NaN, and quiet the first of two.
    assert_eq!(snan.min(one).to_bits(), one.to_bits());
    assert_eq!(one.max(qnan_neg).to_bits(), one.to_bits());
    assert_eq!(snan.max(qnan_neg).to_bits(), 0x7E05);
    // Comparisons: NaN is unordered, even with itself.
    assert!(snan != snan && !(snan < one) && !(snan >= one));
    // Narrowing keeps the top of the payload, quieted.
    assert_eq!(
        Half::from_f32(f32::from_bits(0xFFA0_2000), Rounding::NearestEven).to_bits(),
        0xFF01
    );
}

// ---------------------------------------------------------------------------------------------------------------
// bf16 arithmetic: computed in f32, rounded once
// ---------------------------------------------------------------------------------------------------------------

fn bf16_binary(op: fn(Bf16, Bf16) -> Bf16, reference: fn(f64, f64) -> f64, seed: u64) {
    let oracle = Oracle::new(BF16);
    let mut failures = Vec::new();
    for (a, b) in pairs(BF16, seed, 400_000) {
        let got = op(bf(a), bf(b)).to_bits() as u64;
        check(
            "bf16 op",
            (a, b),
            got,
            oracle.binary(a, b, reference) as u64,
            &mut failures,
        );
    }
    finish(failures);
}

/// Required mutant `bf16-unrounded`: bf16 add returns the f32 sum without the final rounding.
#[test]
fn bf16_add_matches_reference() {
    bf16_binary(|a, b| a + b, |a, b| a + b, 0xBADD);
}

#[test]
fn bf16_sub_mul_div_match_reference() {
    bf16_binary(|a, b| a - b, |a, b| a - b, 0xB5B);
    bf16_binary(|a, b| a * b, |a, b| a * b, 0xB307);
    bf16_binary(|a, b| a / b, |a, b| a / b, 0xBD17);
}

#[test]
fn bf16_sqrt_min_max_neg_abs_exhaustive() {
    let oracle = Oracle::new(BF16);
    let mut failures = Vec::new();
    for b in 0..0x1_0000u32 {
        check(
            "sqrt",
            b,
            bf(b).sqrt().to_bits() as u64,
            oracle.sqrt(b) as u64,
            &mut failures,
        );
        check(
            "neg",
            b,
            (-bf(b)).to_bits() as u64,
            (b ^ 0x8000) as u64,
            &mut failures,
        );
        check(
            "abs",
            b,
            bf(b).abs().to_bits() as u64,
            (b & 0x7FFF) as u64,
            &mut failures,
        );
    }
    for (a, b) in pairs(BF16, 0xB313, 50_000) {
        check(
            "min",
            (a, b),
            bf(a).min(bf(b)).to_bits() as u64,
            oracle.min_max(a, b, false) as u64,
            &mut failures,
        );
        check(
            "max",
            (a, b),
            bf(a).max(bf(b)).to_bits() as u64,
            oracle.min_max(a, b, true) as u64,
            &mut failures,
        );
        let want = if BF16.is_nan(a) || BF16.is_nan(b) {
            None
        } else {
            BF16.decode(a).partial_cmp(&BF16.decode(b))
        };
        if bf(a).partial_cmp(&bf(b)) != want && failures.len() < 20 {
            failures.push(format!("bf16 partial_cmp {a:#x} {b:#x}"));
        }
    }
    finish(failures);
}

#[test]
fn bf16_nan_and_signed_zero_rules() {
    let snan = bf(0x7F81);
    let one = Bf16::ONE;
    assert_eq!((snan + one).to_bits(), 0x7FC1);
    assert_eq!((one - bf(0xFFC3)).to_bits(), 0xFFC3);
    assert_eq!((Bf16::INFINITY - Bf16::INFINITY).to_bits(), 0x7FC0);
    assert_eq!((Bf16::ZERO / Bf16::ZERO).to_bits(), 0x7FC0);
    assert_eq!((Bf16::NEG_ZERO + Bf16::NEG_ZERO).to_bits(), 0x8000);
    assert_eq!((one - one).to_bits(), 0x0000);
    assert_eq!(Bf16::NEG_ZERO.sqrt().to_bits(), 0x8000);
}
