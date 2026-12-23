//! A Rust model of the exact lowering's float helpers (`exact.wjsl`, `exact64.wgsl`), step for step, over a
//! device's native primitives as `kir::Native` describes them. The fake device runs it under its fault modes, so the
//! residual algorithms are proven to repair an inexact native division or square root on every machine (the WGSL is
//! proven against the same reference on lavapipe and real GPUs).

use crate::kir::{FOp, Native, Width};

macro_rules! width_model {
    ($m:ident, $f:ty, $u:ty, $mbits:expr, $bias:expr, $half:expr, $mask:expr) => {
        pub mod $m {
            use crate::kir::Native;

            type F = $f;
            type U = $u;
            const SIGN: U = 1 << (<U>::BITS - 1);
            const MBITS: u32 = $mbits;
            const EMASK: U = ((1 as U) << (<U>::BITS - 1 - MBITS)) - 1;
            const BIAS: i32 = $bias;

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
                let q = x / y;
                if n == Native::Div25Ulp && q != 0.0 && q.is_finite() {
                    let d = ((bits(x) ^ bits(y)) % 5) as i64 - 2;
                    from((bits(q) as i64).wrapping_add(d) as U)
                } else {
                    q
                }
            }
            fn nsqrt(x: F, n: Native) -> F {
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
            pub fn div(a: F, b: F, n: Native) -> F {
                let s = (bits(a) ^ bits(b)) & SIGN;
                let (x, y) = (from(bits(a) & !SIGN), from(bits(b) & !SIGN));
                if x == 0.0 {
                    return from(s);
                }
                let mut q = ndiv(x, y, n);
                q = q + ndiv(resid(x, y, q), y, n);
                q = q + ndiv(resid(x, y, q), y, n);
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
                let mut c = nsqrt(x, n);
                c = c + ndiv(resid(x, c, c), c + c, n);
                c = c + ndiv(resid(x, c, c), c + c, n);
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

width_model!(m32, f32, u32, 23, 127, 0x800, 0xFFFF_F000);
width_model!(m64, f64, u64, 52, 1023, 1 << 26, !((1u64 << 27) - 1));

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

    /// The residual division and square root, with the faulty native primitive, are correctly rounded over 2^20
    /// random pairs per width inside the window (and with the exact primitive too).
    #[test]
    fn residual_div_and_sqrt_repair_an_inexact_native() {
        for w in [Width::F32, Width::F64] {
            let (lo, hi) = kir::window(w);
            let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ w as u64);
            for _ in 0..1 << 20 {
                let a = normal(&mut r, w, lo, hi);
                let span = (hi - lo) / 2;
                let b = normal(&mut r, w, -span / 2, span / 2);
                let want = fop_ieee(w, FOp::Div, a, b);
                if kir::guard_fires(w, kir::guard::DIV_RANGE, a, b, want) {
                    continue;
                }
                for n in [Native::Exact, Native::Div25Ulp] {
                    let got = fop(w, n, FOp::Div, a, b);
                    assert!(
                        same(w, got, want),
                        "{w:?} {n:?} {a:e} / {b:e}: got {got:e}, want {want:e}"
                    );
                }
                let x = a.abs();
                let want = fop_ieee(w, FOp::Sqrt, x, 0.0);
                for n in [Native::Exact, Native::Sqrt1Ulp, Native::Div25Ulp] {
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
            for _ in 0..1 << 16 {
                let b = normal(&mut r, w, -20, 20);
                let q = normal(&mut r, w, -20, 20);
                let p = fop_ieee(w, FOp::Mul, b, q);
                for a in [p, up_at(w, p), dn_at(w, p)] {
                    let want = fop_ieee(w, FOp::Div, a, b);
                    for n in [Native::Exact, Native::Div25Ulp] {
                        let got = fop(w, n, FOp::Div, a, b);
                        assert!(same(w, got, want), "{w:?} {n:?} {a:e} / {b:e}");
                    }
                }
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
