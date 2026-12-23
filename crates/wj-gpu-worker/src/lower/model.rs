//! A Rust model of the exact lowering's float helpers (`exact.wjsl`, `exact64.wgsl`), step for step, over a
//! device's native primitives as `kir::Native` describes them. The fake device runs it under its fault modes, so the
//! residual algorithms are proven to repair an inexact native division or square root on every machine (the WGSL is
//! proven against the same reference on lavapipe and real GPUs).
//!
//! `bounded` is `kir::Native::Bounded`, the error model of a device's native division and square root at the bounds
//! the specs give (`kir::Bound`); `wgsl::helpers` runs the same model inside a shader.

use crate::kir::{FOp, Native, Width};

macro_rules! width_model {
    ($m:ident, $f:ty, $u:ty, $mbits:expr, $bias:expr, $half:expr, $mask:expr, $fmt:expr, $scale:expr) => {
        pub mod $m {
            use crate::kir::Native;
            use crate::lower::model::bounded;

            type F = $f;
            type U = $u;
            const SIGN: U = 1 << (<U>::BITS - 1);
            const MBITS: u32 = $mbits;
            const EMASK: U = ((1 as U) << (<U>::BITS - 1 - MBITS)) - 1;
            const BIAS: i32 = $bias;
            /// Whether the native ops see their operands scaled into [1, 4) (`ex64_sdiv`, `ex64_ssqrt`).
            const SCALE: bool = $scale;

            fn bits(x: F) -> U {
                x.to_bits()
            }
            fn from(b: U) -> F {
                F::from_bits(b)
            }
            fn exp(x: F) -> i32 {
                ((bits(x) >> MBITS) & EMASK) as i32 - BIAS
            }
            /// The high half of a round-and-mask split: integer ops only, so no contraction can touch it.
            fn hi(x: F) -> F {
                from(bits(x).wrapping_add($half) & $mask)
            }
            /// `a * b - p` exactly (Dekker), for `p` the rounded product.
            fn tperr(a: F, b: F, p: F) -> F {
                let (ah, bh) = (hi(a), hi(b));
                let (al, bl) = (a - ah, b - bh);
                (((ah * bh - p) + ah * bl) + al * bh) + al * bl
            }
            fn resid(x: F, y: F, q: F) -> F {
                let p = y * q;
                (x - p) - tperr(y, q, p)
            }
            fn up(x: F) -> F {
                from(bits(x).wrapping_add(1))
            }
            fn dn(x: F) -> F {
                from(bits(x).wrapping_sub(1))
            }
            fn ndiv(x: F, y: F, n: Native) -> F {
                if let Native::Bounded(b) = n {
                    return from(bounded::div(&$fmt, b, bits(x) as u64, bits(y) as u64) as U);
                }
                let q = x / y;
                if n == Native::Div25Ulp && q != 0.0 && q.is_finite() {
                    let d = ((bits(x) ^ bits(y)) % 5) as i64 - 2;
                    from((bits(q) as i64).wrapping_add(d) as U)
                } else {
                    q
                }
            }
            fn nsqrt(x: F, n: Native) -> F {
                if let Native::Bounded(b) = n {
                    return from(bounded::sqrt(&$fmt, b, bits(x) as u64) as U);
                }
                let c = x.sqrt();
                if n == Native::Sqrt1Ulp && c != 0.0 && c.is_finite() {
                    if bits(x) & 1 == 0 {
                        up(c)
                    } else {
                        dn(c)
                    }
                } else {
                    c
                }
            }
            /// `x` with its unbiased exponent set to `e`, sign and fraction kept (`ex64_scale`).
            fn scale(x: F, e: i32) -> F {
                from((bits(x) & !(EMASK << MBITS)) | (((e + BIAS) as U) << MBITS))
            }
            /// The native division as the helpers call it: at f64 on operands scaled into [1, 2) and the quotient
            /// scaled back by an exponent edit (`ex64_sdiv`), at f32 directly (`ex32_ndiv`).
            fn sdiv(x: F, y: F, n: Native) -> F {
                if !SCALE {
                    return ndiv(x, y, n);
                }
                if x == 0.0 {
                    return x;
                }
                let d = exp(x) - exp(y);
                let q = ndiv(scale(x, 0), scale(y, 0), n);
                from(bits(q).wrapping_add((d as U) << MBITS))
            }
            /// The native square root as the helpers call it: at f64 on the operand scaled into [1, 4) by an even
            /// power of two (`ex64_ssqrt`), at f32 directly (`ex32_nsqrt`).
            fn ssqrt(x: F, n: Native) -> F {
                if !SCALE {
                    return nsqrt(x, n);
                }
                let e = exp(x);
                let k = e >> 1;
                let c = nsqrt(scale(x, e - 2 * k), n);
                from(bits(c).wrapping_add((k as U) << MBITS))
            }
            pub fn div(a: F, b: F, n: Native) -> F {
                let s = (bits(a) ^ bits(b)) & SIGN;
                let (x, y) = (from(bits(a) & !SIGN), from(bits(b) & !SIGN));
                if x == 0.0 {
                    return from(s);
                }
                let mut q = sdiv(x, y, n);
                q = q + sdiv(resid(x, y, q), y, n);
                q = q + sdiv(resid(x, y, q), y, n);
                let r = resid(x, y, q);
                let (u, d) = (up(q), dn(q));
                let hu = y * ((u - q) * 0.5);
                let hd = y * ((q - d) * 0.5);
                let mut o = q;
                if r > hu {
                    o = u;
                }
                if r < -hd {
                    o = d;
                }
                from(bits(o) | s)
            }
            pub fn sqrt(x: F, n: Native) -> F {
                if x == 0.0 {
                    return x;
                }
                let mut c = ssqrt(x, n);
                c = c + sdiv(resid(x, c, c), c + c, n);
                c = c + sdiv(resid(x, c, c), c + c, n);
                let (u, d) = (up(c), dn(c));
                let (pu, pd) = (c * u, c * d);
                let mut o = c;
                if x - pu > tperr(c, u, pu) {
                    o = u;
                }
                if x - pd <= tperr(c, d, pd) {
                    o = d;
                }
                o
            }
            pub fn trunc(x: F) -> F {
                let b = bits(x);
                let e = exp(x);
                if e < 0 {
                    return from(b & SIGN);
                }
                if e >= MBITS as i32 {
                    return x;
                }
                from(b & !((((1 as U) << MBITS) - 1) >> e as u32))
            }
            pub fn floor(x: F) -> F {
                let t = trunc(x);
                if x < 0.0 && t != x {
                    t - 1.0
                } else {
                    t
                }
            }
            pub fn ceil(x: F) -> F {
                let t = trunc(x);
                if x > 0.0 && t != x {
                    t + 1.0
                } else {
                    t
                }
            }
            pub fn round(x: F) -> F {
                let t = trunc(x);
                if abs(x - t) >= 0.5 {
                    t + copysign(1.0, x)
                } else {
                    t
                }
            }
            pub fn neg(x: F) -> F {
                from(bits(x) ^ SIGN)
            }
            pub fn abs(x: F) -> F {
                from(bits(x) & !SIGN)
            }
            pub fn copysign(x: F, y: F) -> F {
                from((bits(x) & !SIGN) | (bits(y) & SIGN))
            }
            pub fn min(a: F, b: F) -> F {
                if a < b {
                    a
                } else {
                    b
                }
            }
            pub fn max(a: F, b: F) -> F {
                if a > b {
                    a
                } else {
                    b
                }
            }
            pub fn fop(n: Native, f: crate::kir::FOp, a: F, b: F) -> F {
                use crate::kir::FOp::*;
                match f {
                    Add => a + b,
                    Sub => a - b,
                    Mul => a * b,
                    Div => div(a, b, n),
                    Neg => neg(a),
                    Abs => abs(a),
                    Sqrt => sqrt(a, n),
                    Floor => floor(a),
                    Ceil => ceil(a),
                    Trunc => trunc(a),
                    Round => round(a),
                    Min => min(a, b),
                    Max => max(a, b),
                    Copysign => copysign(a, b),
                }
            }
        }
    };
}

width_model!(
    m32,
    f32,
    u32,
    23,
    127,
    0x800,
    0xFFFF_F000,
    bounded::F32,
    false
);
width_model!(
    m64,
    f64,
    u64,
    52,
    1023,
    1 << 26,
    !((1u64 << 27) - 1),
    bounded::F64,
    true
);

/// `kir::Native::Bounded` on raw bits (`kir::Bound` states the model and cites the specs). Integer arithmetic only:
/// the exact quotient or root to 3 bits past the binade's last place, plus a sticky bit, then a hashed pick between
/// the lowest and the highest float within the bound. `wgsl::helpers` emits the same rule, step for step.
pub mod bounded {
    use crate::kir::Bound;

    /// A float format: fraction bits, exponent bias, exponent-field mask, and the sign bit.
    pub struct Fmt {
        pub m: u32,
        pub bias: i32,
        pub emask: u64,
        pub sign: u64,
    }
    pub const F32: Fmt = Fmt {
        m: 23,
        bias: 127,
        emask: 0xFF,
        sign: 1 << 31,
    };
    pub const F64: Fmt = Fmt {
        m: 52,
        bias: 1023,
        emask: 0x7FF,
        sign: 1 << 63,
    };

    /// A 32-bit avalanche mix (lowbias32).
    pub fn mix(v: u32) -> u32 {
        let mut x = v;
        x ^= x >> 16;
        x = x.wrapping_mul(0x7FEB_352D);
        x ^= x >> 15;
        x = x.wrapping_mul(0x846C_A68B);
        x ^ (x >> 16)
    }

    /// The hash of a call: the seed, then the operands' 32-bit words (low word first), then a tag for the op,
    /// folded innermost-last: `mix(seed ^ mix(w0 ^ mix(w1 ^ ... mix(wn ^ tag))))`.
    fn hash(f: &Fmt, seed: u32, ops: &[u64], tag: u32) -> u32 {
        let mut words = vec![seed];
        for &b in ops {
            words.push(b as u32);
            if f.m > 23 {
                words.push((b >> 32) as u32);
            }
        }
        let mut acc = tag;
        for &w in words[1..].iter().rev() {
            acc = mix(w ^ acc);
        }
        mix(words[0] ^ acc)
    }

    /// Outside the range the specs bound the native ops in (single precision's normal exponents, at both widths).
    fn out(e: i32) -> bool {
        !(-125..=125).contains(&e)
    }

    /// Where the specs leave the accuracy undefined: an arbitrary float (`b` with its top 23 fraction bits
    /// scrambled by the hash).
    fn garbage(f: &Fmt, b: u64, h: u32) -> u64 {
        b ^ (((h | 1) & 0x7F_FFFF) as u64) << (f.m - 23)
    }

    /// The float whose significand is `v`, in units of 2^(e - m - 3) for v in [2^(m+3), 2^(m+4)] (one binade above
    /// or below when `v` leaves it).
    fn tobits(f: &Fmt, v: u64, e: i32) -> u64 {
        let m = f.m;
        let (v, e) = if v >= 1 << (m + 4) {
            (v >> 4, e + 1)
        } else if v >= 1 << (m + 3) {
            (v >> 3, e)
        } else {
            (v >> 2, e - 1)
        };
        (((e + f.bias) as u64) << m) + (v - (1 << m))
    }

    /// The bound in units of 2^(e - m - 3): `halves` half ULP at `p` bits.
    pub fn units(f: &Fmt, halves: u32, p: u32) -> u64 {
        assert!(
            (1..=f.m + 3).contains(&p),
            "a ULP at {p} bits is coarser than the model's units"
        );
        (halves as u64) << (f.m + 3 - p)
    }

    /// The exact result t = (q + sticky) * 2^(e - m - 3), q in [2^(m+3), 2^(m+4)): the lowest float at or above
    /// t - bound, the highest at or below t + bound, and a hashed pick between them. ULP(t) is the gap above t's
    /// binade start, except at an exact power of two, where Vulkan `spirvenv-ulp` makes it the smaller gap below.
    fn pick(f: &Fmt, q: u64, sticky: bool, e: i32, units: u64, h: u32) -> u64 {
        let m = f.m;
        let b = if q == 1 << (m + 3) && !sticky {
            units >> 1
        } else {
            units
        };
        let hi = q + b;
        let fh = if hi >= 1 << (m + 4) {
            hi & !15
        } else {
            hi & !7
        };
        let lo = q - b;
        let g: u64 = if lo < 1 << (m + 3) { 4 } else { 8 };
        let fl = if sticky {
            (lo & !(g - 1)) + g
        } else {
            (lo + g - 1) & !(g - 1)
        };
        let (bl, bh) = (tobits(f, fl, e), tobits(f, fh, e));
        match h & 3 {
            0 => bl,
            1 => bh,
            _ => {
                let r = if f.m > 23 {
                    (((mix(h ^ 0x9E37_79B9) as u64) << 32) | h as u64) >> 2
                } else {
                    (h >> 2) as u64
                };
                bl + r % (bh - bl + 1)
            }
        }
    }

    /// The native division `x / y` on raw bits.
    pub fn div(f: &Fmt, bd: Bound, bx: u64, by: u64) -> u64 {
        let m = f.m;
        let s = (bx ^ by) & f.sign;
        if bx & (f.sign - 1) == 0 {
            return s;
        }
        let ex = ((bx >> m) & f.emask) as i32 - f.bias;
        let ey = ((by >> m) & f.emask) as i32 - f.bias;
        let frac = (1u64 << m) - 1;
        let (mx, my) = ((bx & frac) | 1 << m, (by & frac) | 1 << m);
        let (e, n) = if mx >= my {
            (ex - ey, m + 4)
        } else {
            (ex - ey - 1, m + 5)
        };
        let (mut r, mut q) = (mx, 0u64);
        for _ in 0..n {
            q <<= 1;
            if r >= my {
                r -= my;
                q |= 1;
            }
            r <<= 1;
        }
        let h = hash(f, bd.seed, &[bx, by], 1);
        if out(ex) || out(ey) || out(e) {
            return s | garbage(f, bx & !f.sign, h);
        }
        s | pick(f, q, r != 0, e, units(f, bd.div_half_ulps, bd.precision), h)
    }

    /// The native square root on raw bits.
    pub fn sqrt(f: &Fmt, bd: Bound, bx: u64) -> u64 {
        let m = f.m;
        if bx & (f.sign - 1) == 0 {
            return bx;
        }
        let eu = ((bx >> m) & f.emask) as i32 - f.bias;
        let mx = (bx & ((1u64 << m) - 1)) | 1 << m;
        // X = mx * 2^k with eu - m - k even, so sqrt(X) * 2^((eu - m - k) / 2) is the root.
        let k = if (eu - m as i32 - (m as i32 + 6)) & 1 == 0 {
            m as i32 + 6
        } else {
            m as i32 + 7
        };
        let (mut r, mut rem) = (0u64, 0u64);
        for j in (0..=m as i32 + 3).rev() {
            let sh = 2 * j - k;
            let pair = if sh >= 0 {
                (mx >> sh) & 3
            } else if sh == -1 {
                (mx << 1) & 3
            } else {
                0
            };
            rem = (rem << 2) | pair;
            let t = (r << 2) | 1;
            r <<= 1;
            if rem >= t {
                rem -= t;
                r |= 1;
            }
        }
        let e = ((eu - m as i32 - k) >> 1) + m as i32 + 3;
        let h = hash(f, bd.seed, &[bx], 2);
        if bx & f.sign != 0 || out(eu) {
            return garbage(f, bx, h);
        }
        pick(
            f,
            r,
            rem != 0,
            e,
            units(f, bd.sqrt_half_ulps, bd.precision),
            h,
        )
    }
}

/// One float op through the helpers at width `w`, over native primitives `n`.
pub fn fop(w: Width, n: Native, f: FOp, a: f64, b: f64) -> f64 {
    match w {
        Width::F32 => m32::fop(n, f, a as f32, b as f32) as f64,
        Width::F64 => m64::fop(n, f, a, b),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::kir;
    use crate::kir::Bound;

    /// The spec-bound error model at a few seeds (`kir::Bound::spec`).
    const BOUNDED: [Native; 3] = [
        Native::Bounded(Bound::spec(1)),
        Native::Bounded(Bound::spec(2)),
        Native::Bounded(Bound::spec(0x5EED_B0B0)),
    ];

    /// A small deterministic generator (xorshift*), so a failure names its seed.
    pub(crate) struct Rng(pub u64);
    impl Rng {
        pub fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
    }

    /// A normal value at width with an unbiased exponent in `[lo, hi]` and random sign and fraction.
    fn normal(r: &mut Rng, w: Width, lo: i32, hi: i32) -> f64 {
        let x = r.next();
        let e = lo + (x % (hi - lo + 1) as u64) as i32;
        match w {
            Width::F32 => {
                let b = ((x >> 32) as u32 & 0x807F_FFFF) | (((e + 127) as u32) << 23);
                f32::from_bits(b) as f64
            }
            Width::F64 => {
                f64::from_bits((r.next() & 0x800F_FFFF_FFFF_FFFF) | (((e + 1023) as u64) << 52))
            }
        }
    }

    fn same(w: Width, a: f64, b: f64) -> bool {
        kir::bits_at(w, a) == kir::bits_at(w, b)
    }

    /// The natives a pass checks: the exact one and the fixed faults every time, and the spec-bound error model at
    /// several seeds every fourth pass (it divides bit by bit, so it costs more).
    fn natives(i: u32, fixed: &[Native]) -> Vec<Native> {
        let mut v = fixed.to_vec();
        if i % 4 == 0 {
            v.extend(BOUNDED);
        }
        v
    }

    /// The residual division and square root, with the faulty native primitive, are correctly rounded over 2^20
    /// random pairs per width inside the window (and with the exact primitive too). The faults include native
    /// errors anywhere the specs allow (`Native::Bounded`).
    #[test]
    fn residual_div_and_sqrt_repair_an_inexact_native() {
        for w in [Width::F32, Width::F64] {
            let (lo, hi) = kir::window(w);
            let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ w as u64);
            for i in 0..1 << 20 {
                let a = normal(&mut r, w, lo, hi);
                let span = (hi - lo) / 2;
                let b = normal(&mut r, w, -span / 2, span / 2);
                let want = fop_ieee(w, FOp::Div, a, b);
                if kir::guard_fires(w, kir::guard::DIV_RANGE, a, b, want) {
                    continue;
                }
                for n in natives(i, &[Native::Exact, Native::Div25Ulp]) {
                    let got = fop(w, n, FOp::Div, a, b);
                    assert!(
                        same(w, got, want),
                        "{w:?} {n:?} {a:e} / {b:e}: got {got:e}, want {want:e}"
                    );
                }
                let x = a.abs();
                let want = fop_ieee(w, FOp::Sqrt, x, 0.0);
                for n in natives(i, &[Native::Exact, Native::Sqrt1Ulp, Native::Div25Ulp]) {
                    let got = fop(w, n, FOp::Sqrt, x, 0.0);
                    assert!(
                        same(w, got, want),
                        "{w:?} {n:?} sqrt {x:e}: got {got:e}, want {want:e}"
                    );
                }
            }
        }
    }

    /// Quotients that land next to a rounding boundary: `a = b * q ± tiny` for a representable `q`.
    #[test]
    fn residual_div_rounds_near_midpoints() {
        for w in [Width::F32, Width::F64] {
            let mut r = Rng(0xD1B5_4A32_D192_ED03 ^ w as u64);
            for i in 0..1 << 16 {
                let b = normal(&mut r, w, -20, 20);
                let q = normal(&mut r, w, -20, 20);
                let p = fop_ieee(w, FOp::Mul, b, q);
                for a in [p, up_at(w, p), dn_at(w, p)] {
                    let want = fop_ieee(w, FOp::Div, a, b);
                    for n in natives(i, &[Native::Exact, Native::Div25Ulp]) {
                        let got = fop(w, n, FOp::Div, a, b);
                        assert!(same(w, got, want), "{w:?} {n:?} {a:e} / {b:e}");
                    }
                }
            }
        }
    }

    /// `bounded` against the reference model it was written from (a Python port of the same integer rule, run with
    /// `Bound::spec`): quotients and roots inside the specified range, a power-of-two quotient and root, and the
    /// out-of-range garbage (a huge quotient, a negative root).
    #[test]
    fn bounded_matches_the_reference_vectors() {
        // (seed, x, y, x / y, sqrt(x))
        let f32s: [(u32, u64, u64, u64, u64); 10] = [
            (1, 0x3f800000, 0x40400000, 0x3eaaaaab, 0x3f7ffff6),
            (2, 0x40000000, 0x3f800000, 0x3fffffff, 0x3fb504f4),
            (3, 0xc0f00000, 0x3dcccccd, 0xc2960002, 0xc0c222d9),
            (4, 0x501502f9, 0xac531b32, 0xe334b34c, 0x47c3500a),
            (5, 0x3f974224, 0x504a0777, 0x2ebfaa83, 0x3f8b24d8),
            (6, 0x3499a035, 0x5a5c9c22, 0x19b24536, 0x3a0c3a86),
            (7, 0x3be0ec7d, 0x4f611aa7, 0x2bffcb81, 0x3da9ad50),
            (8, 0x32443f42, 0x31516d4a, 0x406fe3a6, 0x38e0242c),
            (9, 0x7149f2ca, 0x0da24260, 0x7105de19, 0x58635fa0),
            (9, 0xbf800000, 0x3f800000, 0xbf800001, 0xbfb03945),
        ];
        let f64s: [(u32, u64, u64, u64, u64); 10] = [
            (
                1,
                0x3ff0000000000000,
                0x4008000000000000,
                0x3fd5555595df7aa4,
                0x3fefffff14187973,
            ),
            (
                2,
                0x4000000000000000,
                0x3ff0000000000000,
                0x3fffffffb0000000,
                0x3ff6a09d822fe85c,
            ),
            (
                3,
                0xc01e000000000000,
                0x3fb999999999999a,
                0xc052bfffcff0ff24,
                0xc01d1c0d60000000,
            ),
            (
                4,
                0x4202a05f20000000,
                0xbd8a636641c4df1a,
                0xc46696690dbd1cc3,
                0x40f86a0140000000,
            ),
            (
                5,
                0x42b7f90abc38d756,
                0x3f086ff06a769806,
                0x439f644ee269ecef,
                0x415395b7040fe980,
            ),
            (
                6,
                0x420f69789d9b532a,
                0x3de8b3894f3d4e7b,
                0x441458c5971f37b2,
                0x40ffb4637fa1d371,
            ),
            (
                7,
                0x41d84f42548a84a5,
                0x3ccc63d5bb3a6a06,
                0x44fb669958f9c158,
                0x40e3b8ce35450f62,
            ),
            (
                8,
                0x431b070e34d57084,
                0x42377f1cba49c19f,
                0x40d2678add39c3e9,
                0x4184cb947668ed64,
            ),
            (
                9,
                0x7e37e43c8800759c,
                0x3ff0000000000000,
                0x7e30c4f46800759c,
                0x7e363c662800759c,
            ),
            (
                9,
                0xbff0000000000000,
                0x3ff0000000000000,
                0xbfefffffe9367668,
                0xbffdd0c960000000,
            ),
        ];
        for (f, v) in [(&bounded::F32, f32s), (&bounded::F64, f64s)] {
            for (seed, x, y, q, c) in v {
                let b = Bound::spec(seed);
                assert_eq!(
                    bounded::div(f, b, x, y),
                    q,
                    "m={} seed {seed} {x:#x} / {y:#x}",
                    f.m
                );
                assert_eq!(
                    bounded::sqrt(f, b, x),
                    c,
                    "m={} seed {seed} sqrt {x:#x}",
                    f.m
                );
            }
        }
    }

    /// A positive normal float as (significand, exponent of its last place, unbiased exponent).
    fn parts(f: &bounded::Fmt, b: u64) -> (i128, i32, i32) {
        let e = ((b >> f.m) & f.emask) as i32 - f.bias;
        let s = (b & ((1u64 << f.m) - 1)) | 1 << f.m;
        (s as i128, e - f.m as i32, e)
    }

    /// `a * 2^i` and `b * 2^j` over the smaller exponent, so they compare as integers.
    fn align(a: i128, i: i32, b: i128, j: i32) -> (i128, i128) {
        let lo = i.min(j);
        let up = |v: i128, s: i32| {
            assert!(
                v.unsigned_abs().leading_zeros() as i32 > s + 1,
                "{v} << {s} overflows"
            );
            v << s
        };
        (up(a, i - lo), up(b, j - lo))
    }

    /// Whether `q` is within `halves` half ULP (at 24 bits) of `x / y`, all positive normals: twice
    /// `|q * y - x|` against `halves * ULP * y`.
    fn div_within(f: &bounded::Fmt, halves: i128, x: u64, y: u64, q: u64) -> bool {
        let ((xs, xl, xe), (ys, yl, ye), (qs, ql, _)) = (parts(f, x), parts(f, y), parts(f, q));
        let et = xe - ye - (xs < ys) as i32;
        // spirvenv-ulp: at an exact power of two the gap is the smaller one below.
        let ulp = et - 23 - (xs == ys) as i32;
        let (p, xx) = align(qs * ys, ql + yl, xs, xl);
        let lhs = 2 * (p - xx).abs();
        let (l, r) = align(lhs, (ql + yl).min(xl), halves * ys, ulp + yl);
        l <= r
    }

    /// Whether `c` is within `halves` half ULP (at 24 bits) of `sqrt(x)`, both positive normals:
    /// `(c - B)^2 <= x <= (c + B)^2` for B the bound.
    fn sqrt_within(f: &bounded::Fmt, halves: i128, x: u64, c: u64) -> bool {
        let ((xs, xl, xe), (cs, cl, _)) = (parts(f, x), parts(f, c));
        let et = xe >> 1;
        let pow2 = xs == 1 << f.m && xe & 1 == 0;
        let ulp = et - 23 - pow2 as i32;
        // B = halves * 2^(ulp - 1).
        let (cc, bb) = align(cs, cl, halves, ulp - 1);
        let e0 = cl.min(ulp - 1);
        let (lo, hi) = (cc - bb, cc + bb);
        assert!(lo > 0);
        let (l2, xx) = align(lo * lo, 2 * e0, xs, xl);
        let (h2, xx2) = align(hi * hi, 2 * e0, xs, xl);
        l2 <= xx && xx2 <= h2
    }

    /// `bounded` stays within the spec bound (`Bound::spec`: 2.5 ULP division, 10 ULP square root, at 24 bits) and
    /// reaches it: checked in exact integer arithmetic over random normal operands, its results include the lowest
    /// and the highest float the bound allows (the next float out is outside the bound), at both widths.
    #[test]
    fn bounded_stays_within_and_reaches_the_spec_bound() {
        for (f, w) in [(&bounded::F32, Width::F32), (&bounded::F64, Width::F64)] {
            let mut r = Rng(0xB0B0_5EED_1234_5678 ^ f.m as u64);
            let (mut n, mut edges) = (0, [0u32; 4]);
            for i in 0..1 << 14 {
                let b = Bound::spec(r.next() as u32);
                let abs_bits = |x: f64| kir::bits_at(w, x.abs());
                let x = abs_bits(normal(&mut r, w, -60, 60));
                let y = abs_bits(normal(&mut r, w, -60, 60));
                let x = if i % 64 == 0 {
                    x & !((1u64 << f.m) - 1)
                } else {
                    x
                };
                let y = if i % 32 == 0 {
                    (x & ((1u64 << f.m) - 1)) | (y & !((1u64 << f.m) - 1))
                } else {
                    y
                };
                let q = bounded::div(f, b, x, y);
                let c = bounded::sqrt(f, b, x);
                let (hd, hs) = (b.div_half_ulps as i128, b.sqrt_half_ulps as i128);
                assert!(
                    div_within(f, hd, x, y, q),
                    "m={} {b:?} {x:#x} / {y:#x} = {q:#x}",
                    f.m
                );
                assert!(
                    sqrt_within(f, hs, x, c),
                    "m={} {b:?} sqrt {x:#x} = {c:#x}",
                    f.m
                );
                edges[0] += !div_within(f, hd, x, y, q - 1) as u32;
                edges[1] += !div_within(f, hd, x, y, q + 1) as u32;
                edges[2] += !sqrt_within(f, hs, x, c - 1) as u32;
                edges[3] += !sqrt_within(f, hs, x, c + 1) as u32;
                n += 1;
            }
            for (k, e) in edges.iter().enumerate() {
                assert!(*e > n / 5, "m={}: edge {k} reached {e} times in {n}", f.m);
            }
        }
    }

    /// The bit-level helpers equal Rust's own operations everywhere the guards let a lane through.
    #[test]
    fn bit_helpers_match_rust() {
        for w in [Width::F32, Width::F64] {
            let mut r = Rng(0xA076_1D64_78BD_642F ^ w as u64);
            for k in 0..1 << 18 {
                let (a, b) = if k % 2 == 0 {
                    (normal(&mut r, w, -30, 60), normal(&mut r, w, -30, 60))
                } else {
                    let x = r.next();
                    match w {
                        Width::F32 => (
                            f32::from_bits(x as u32) as f64,
                            f32::from_bits((x >> 32) as u32) as f64,
                        ),
                        Width::F64 => (f64::from_bits(x), f64::from_bits(r.next())),
                    }
                };
                if kir::special(w, a) || kir::special(w, b) {
                    continue;
                }
                for f in [
                    FOp::Neg,
                    FOp::Abs,
                    FOp::Floor,
                    FOp::Ceil,
                    FOp::Trunc,
                    FOp::Round,
                    FOp::Copysign,
                ] {
                    let (got, want) = (fop(w, Native::Exact, f, a, b), fop_ieee(w, f, a, b));
                    assert!(
                        same(w, got, want),
                        "{w:?} {f:?} {a:e} {b:e}: got {got:e}, want {want:e}"
                    );
                }
                for f in [FOp::Min, FOp::Max] {
                    if !kir::guard_fires(w, kir::guard::SIGNED_ZERO_TIE, a, b, 0.0) {
                        assert!(
                            same(w, fop(w, Native::Exact, f, a, b), fop_ieee(w, f, a, b)),
                            "{w:?} {f:?} {a:e} {b:e}"
                        );
                    }
                }
            }
            for x in [
                0.5,
                -0.5,
                1.5,
                -1.5,
                2.5,
                -2.5,
                0.49999997,
                -0.0,
                0.0,
                4503599627370495.5,
                8388607.5,
                -8388607.5,
            ] {
                let x = match w {
                    Width::F32 => x as f32 as f64,
                    Width::F64 => x,
                };
                for f in [FOp::Floor, FOp::Ceil, FOp::Trunc, FOp::Round] {
                    assert!(
                        same(w, fop(w, Native::Exact, f, x, 0.0), fop_ieee(w, f, x, 0.0)),
                        "{w:?} {f:?} {x:e}"
                    );
                }
            }
        }
    }

    fn up_at(w: Width, x: f64) -> f64 {
        match w {
            Width::F32 => f32::from_bits((x as f32).to_bits() + 1) as f64,
            Width::F64 => f64::from_bits(x.to_bits() + 1),
        }
    }
    fn dn_at(w: Width, x: f64) -> f64 {
        match w {
            Width::F32 => f32::from_bits((x as f32).to_bits() - 1) as f64,
            Width::F64 => f64::from_bits(x.to_bits() - 1),
        }
    }

    /// The reference op (the kernel IR's own `fop`, through a one-op kernel's evaluation).
    fn fop_ieee(w: Width, f: FOp, a: f64, b: f64) -> f64 {
        kir::fop_ref(w, f, a, b)
    }
}
