//! The exactness algorithms of the lowered kernels (`lower`), mirrored in Rust, which never contracts or reassociates
//! float operations. The shader and this mirror are the same steps in the same order, so:
//!
//! - the tests here prove the algorithms themselves (a correctly rounded quotient and square root, or a flag) on every
//!   machine, against the CPU's own `/` and `sqrt`;
//! - the contract probe compares the device's exact product (`tprod`, the base of both) with this one bit for bit, which
//!   is how a device that contracts `a * b - c` into an FMA, or flushes a step, is caught before any kernel runs.
//!
//! `None` is a flagged lane: the CPU computes it.

macro_rules! exact_impl {
    ($m:ident, $f:ty, $u:ty, $split:expr, $dlo:expr, $dhi:expr, $slo:expr, $shi:expr) => {
        pub mod $m {
            /// `x * y == p + e` exactly (Dekker's product with Veltkamp's split), for `x`, `y` in the division range.
            pub fn tprod(x: $f, y: $f) -> ($f, $f) {
                let p = x * y;
                let (ah, al) = split(x);
                let (bh, bl) = split(y);
                let h = ah * bh;
                let e1 = h - p;
                let m1 = ah * bl;
                let e2 = e1 + m1;
                let m2 = al * bh;
                let e3 = e2 + m2;
                let m3 = al * bl;
                (p, e3 + m3)
            }

            pub fn split(x: $f) -> ($f, $f) {
                let t = $split * x;
                let s = t - x;
                let hi = t - s;
                (hi, x - hi)
            }

            pub fn nxt(x: $f) -> $f {
                <$f>::from_bits(x.to_bits() + 1)
            }

            pub fn prv(x: $f) -> $f {
                <$f>::from_bits(x.to_bits() - 1)
            }

            /// The bounds of a division's operands and quotient (their magnitudes) for which every step is exact.
            pub const DIV_LO: $f = $dlo;
            pub const DIV_HI: $f = $dhi;
            /// The bounds of a square root's operand (the f64 one is scaled first, so only finite and normal matter).
            pub const SQRT_LO: $f = $slo;
            pub const SQRT_HI: $f = $shi;

            fn inr(x: $f) -> bool {
                (DIV_LO..=DIV_HI).contains(&x)
            }

            /// Correct a positive quotient estimate `q` of `x / y` to the correctly rounded one, or flag.
            pub fn fix_div(x: $f, y: $f, q0: $f) -> Option<$f> {
                let mut q = q0;
                if !(inr(x) && inr(y) && inr(q)) {
                    return None;
                }
                for _ in 0..4 {
                    let (ph, pl) = tprod(q, y);
                    let d = x - ph;
                    let r = d - pl;
                    let (qu, qd) = (nxt(q), prv(q));
                    let hu = (qu - q) * y * 0.5;
                    let hd = (q - qd) * y * 0.5;
                    if r < hu && r > -hd {
                        return Some(q);
                    }
                    if r == hu || r == -hd {
                        return None;
                    }
                    q = if r > 0.0 { qu } else { qd };
                    if !inr(q) {
                        return None;
                    }
                }
                None
            }

            /// Correct a positive root estimate `c0` of `sqrt(a)` to the correctly rounded one (Tuckerman's test with
            /// exact products), or flag.
            pub fn fix_sqrt(a: $f, c0: $f) -> Option<$f> {
                let mut c = c0;
                for _ in 0..4 {
                    let (cu, cd) = (nxt(c), prv(c));
                    let (lh, ll) = tprod(c, cd);
                    let (hh, hl) = tprod(c, cu);
                    let above = a - lh > ll;
                    let below = a - hh <= hl;
                    if above && below {
                        return Some(c);
                    }
                    c = if !below { cu } else { cd };
                }
                None
            }

            /// The sign of a quotient, and the operands' magnitudes; `Err` is the answer itself (or a flag).
            pub fn div_prep(a: $f, b: $f) -> Result<($u, $f, $f), Option<$f>> {
                let s = (a.to_bits() ^ b.to_bits()) & (1 << (<$u>::BITS - 1));
                if b == 0.0 {
                    return Err(None);
                }
                if a == 0.0 {
                    return Err(Some(<$f>::from_bits(s)));
                }
                Ok((s, a.abs(), b.abs()))
            }
        }
    };
}

exact_impl!(f32x, f32, u32, 4097.0f32, 1.4551915228366852e-11f32 /* 2^-36 */, 68719476736.0f32 /* 2^36 */, 8.673617379884035e-19f32 /* 2^-60 */, 1.152921504606847e18f32 /* 2^60 */);
exact_impl!(f64x, f64, u64, 134217729.0f64, 3.8725919148493183e-121f64 /* 2^-400 */, 2.5822498780869086e120f64 /* 2^400 */, f64::MIN_POSITIVE, f64::MAX);

/// The f32 division of a lowered kernel: the native quotient, corrected.
pub fn div32(a: f32, b: f32) -> Option<f32> {
    match f32x::div_prep(a, b) {
        Err(r) => r,
        Ok((s, x, y)) => f32x::fix_div(x, y, x / y).map(|q| f32::from_bits(q.to_bits() | s)),
    }
}

/// The f32 square root of a lowered kernel: the native root, corrected.
pub fn sqrt32(a: f32) -> Option<f32> {
    if a == 0.0 {
        return Some(a);
    }
    if !(f32x::SQRT_LO..=f32x::SQRT_HI).contains(&a) {
        return None;
    }
    f32x::fix_sqrt(a, a.sqrt())
}

/// `2^e` as an f64 (`e` in the normal range).
pub fn pow2(e: i32) -> f64 {
    f64::from_bits(((1023 + e) as u64) << 52)
}

/// The f64 quotient estimate of a lowered kernel (no native f64 division: some devices lack it): an f32 reciprocal of
/// the divisor's significand, two Newton steps, then the exponent.
pub fn rcp_q64(x: f64, y: f64) -> f64 {
    let yb = y.to_bits();
    let e = ((yb >> 52) & 0x7ff) as i32 - 1023;
    let m = f64::from_bits((yb & ((1u64 << 52) - 1)) | (1023u64 << 52));
    let mut r = (1.0f32 / m as f32) as f64;
    r = r * (2.0 - m * r);
    r = r * (2.0 - m * r);
    (x * r) * f64::from_bits(((1023 - e) as u32 as u64) << 52)
}

pub fn div64(a: f64, b: f64) -> Option<f64> {
    match f64x::div_prep(a, b) {
        Err(r) => r,
        Ok((s, x, y)) => {
            if !(f64x::DIV_LO..=f64x::DIV_HI).contains(&y) {
                return None;
            }
            f64x::fix_div(x, y, rcp_q64(x, y)).map(|q| f64::from_bits(q.to_bits() | s))
        }
    }
}

/// The f64 square root of a lowered kernel (no native f64 root: DX12 lacks it): scale by an even power of two into
/// `[1, 4)`, an f32 reciprocal root, two Newton steps, correct, scale back.
pub fn sqrt64(a: f64) -> Option<f64> {
    if a == 0.0 {
        return Some(a);
    }
    if a < 0.0 || !a.is_normal() {
        return None;
    }
    let e = ((a.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    let k = e >> 1;
    let s = pow2(-k);
    let m = (a * s) * s;
    let mut y = (1.0f32 / (m as f32).sqrt()) as f64;
    y = y * (1.5 - 0.5 * m * y * y);
    y = y * (1.5 - 0.5 * m * y * y);
    f64x::fix_sqrt(m, m * y).map(|c| c * pow2(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator (no dependency).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn the_exact_product_is_exact() {
        let mut g = Rng(0x9e3779b97f4a7c15);
        for _ in 0..200_000 {
            let x = f32::from_bits((g.next() as u32 & 0x007f_ffff) | (((g.next() % 60) as u32 + 97) << 23));
            let y = f32::from_bits((g.next() as u32 & 0x007f_ffff) | (((g.next() % 60) as u32 + 97) << 23));
            let (p, e) = f32x::tprod(x, y);
            assert_eq!(x as f64 * y as f64, p as f64 + e as f64, "{x:e} * {y:e}");
        }
    }

    #[test]
    fn f32_division_and_root_are_the_cpus_or_flagged() {
        let mut g = Rng(0x2545f4914f6cdd1d);
        let (mut flagged, mut n) = (0u32, 0u32);
        for _ in 0..400_000 {
            let a = f32::from_bits(g.next() as u32);
            let b = f32::from_bits(g.next() as u32);
            if !a.is_finite() || !b.is_finite() {
                continue;
            }
            n += 1;
            match div32(a, b) {
                Some(q) => assert_eq!(q.to_bits(), (a / b).to_bits(), "{a:e} / {b:e}"),
                None => flagged += 1,
            }
            if let Some(r) = sqrt32(a) {
                assert_eq!(r.to_bits(), a.sqrt().to_bits(), "sqrt {a:e}");
            }
            // a deliberately poor estimate (a few ulps off) still corrects or flags, never a wrong answer
            if let Ok((s, x, y)) = f32x::div_prep(a, b) {
                let off = f32::from_bits((x / y).to_bits().wrapping_add((g.next() % 5) as u32).wrapping_sub(2));
                if let Some(q) = f32x::fix_div(x, y, off) {
                    assert_eq!(f32::from_bits(q.to_bits() | s).to_bits(), (a / b).to_bits());
                }
            }
        }
        // random bit patterns span all exponents: most are outside the exact range, but not all
        assert!(flagged < n, "everything flagged");
        // in range, nothing is flagged
        for i in 1..20_000u32 {
            let a = 1.0 + i as f32 * 0.000_37;
            let b = 3.0 - i as f32 * 0.000_11;
            assert_eq!(div32(a, b).map(f32::to_bits), Some((a / b).to_bits()));
            assert_eq!(sqrt32(a).map(f32::to_bits), Some(a.sqrt().to_bits()));
            assert_eq!(div32(-a, b).map(f32::to_bits), Some((-a / b).to_bits()));
        }
        assert_eq!(div32(0.0, 3.0).map(f32::to_bits), Some(0.0f32.to_bits()));
        assert_eq!(div32(-0.0, 3.0).map(f32::to_bits), Some((-0.0f32).to_bits()));
        assert_eq!(div32(0.0, -3.0).map(f32::to_bits), Some((-0.0f32).to_bits()));
        assert_eq!(div32(1.0, 0.0), None);
        assert_eq!(sqrt32(-0.0).map(f32::to_bits), Some((-0.0f32).to_bits()));
        assert_eq!(sqrt32(-1.0), None);
    }

    #[test]
    fn f64_division_and_root_are_the_cpus_or_flagged() {
        let mut g = Rng(0x853c49e6748fea9b);
        let mut ok = 0u32;
        for _ in 0..400_000 {
            let a = f64::from_bits(g.next());
            let b = f64::from_bits(g.next());
            if !a.is_finite() || !b.is_finite() {
                continue;
            }
            if let Some(q) = div64(a, b) {
                assert_eq!(q.to_bits(), (a / b).to_bits(), "{a:e} / {b:e}");
                ok += 1;
            }
            if let Some(r) = sqrt64(a) {
                assert_eq!(r.to_bits(), a.sqrt().to_bits(), "sqrt {a:e}");
            }
        }
        assert!(ok > 1000, "almost everything flagged: {ok}");
        for i in 1..20_000u32 {
            let a = 1.0 + i as f64 * 0.000_37;
            let b = 3.0 - i as f64 * 0.000_11;
            assert_eq!(div64(a, b).map(f64::to_bits), Some((a / b).to_bits()));
            assert_eq!(sqrt64(a * 1e200).map(f64::to_bits), Some((a * 1e200).sqrt().to_bits()));
            assert_eq!(sqrt64(a * 1e-300).map(f64::to_bits), Some((a * 1e-300).sqrt().to_bits()));
        }
        // every positive normal has its root (the scaling covers the whole range)
        for e in -1022..1024 {
            let a = pow2(e) * 1.37;
            if a.is_normal() {
                assert_eq!(sqrt64(a).map(f64::to_bits), Some(a.sqrt().to_bits()), "2^{e}");
            }
        }
    }
}
