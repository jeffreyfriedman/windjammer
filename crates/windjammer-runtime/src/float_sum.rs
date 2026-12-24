//! The std float `sum()`: the correctly rounded value of the exact sum of the elements.
//!
//! Contract (the same in every engine; the interpreter includes this file and the Rust backend inlines it as
//! `mod wj_float_sum`, so there is one implementation per element type):
//!
//! * no NaN or infinity among the elements: the exact mathematical sum, rounded ONCE to the element type
//!   (round to nearest, ties to even). The result does not depend on the order of the elements. A finite exact sum
//!   beyond the largest finite value rounds to the infinity of its sign, as IEEE 754 rounding does;
//! * an exact sum of zero is `-0.0` only when every element is `-0.0` (and for an empty sum), otherwise `+0.0`;
//! * some element is NaN: the first NaN (smallest index), bits unchanged;
//! * no NaN, both `+inf` and `-inf`: the canonical quiet NaN `f64::NAN` / `f32::NAN` (bits `0x7ff8000000000000` /
//!   `0x7fc00000`, positive);
//! * otherwise an infinity among the elements: that infinity.
//!
//! Left-to-right accumulation is spelled `fold` or a loop; this is the only meaning of `sum()` on floats.
//!
//! ## Why the result is correctly rounded
//!
//! Every finite float is `m * 2^(q - B)` with an integer `m < 2^P` (`P` = 53 / 24 significand bits) and an integer
//! `q >= 0` (`B` = 1074 / 149: `2^-B` is the least subnormal). So `2^B` times any finite sum is an integer, and the
//! accumulator below holds that integer EXACTLY: a fixed-point number spread over `L` signed 64-bit limbs of 32
//! digits each (limb `i` weighs `2^(32 i)`). Adding an element adds `m << (q mod 32)` (less than 2^85) as three
//! 32-bit pieces to limbs `q/32 .. q/32 + 2`; nothing is rounded or dropped. Limbs may hold carries in their upper
//! bits; a carry pass every 2^30 additions keeps each `|limb| < 2^32 + 2^30 * 2^32 < 2^63`, so no limb overflows.
//! `L` covers the largest exact sum of 2^64 maximal elements (bit 2162 for f64, 341 for f32) with spare limbs, so
//! there is no intermediate overflow at all: `[MAX, MAX, -MAX]` is exactly `MAX`, and only the final rounding can
//! produce an infinity.
//!
//! The final rounding normalizes the limbs (every limb in `[0, 2^32)`, the sign moved out), takes the top three
//! limbs `x` (at least 65 significant bits once the top limb is past limb 1, so the round bit is inside `x`), and an
//! OR of all lower limbs as the sticky bit. It drops `s` low bits of `x`, with `s` chosen so the kept part has `P`
//! bits or, below the normal range, so its weight is the least subnormal (gradual underflow). It rounds up when the
//! dropped part exceeds half an ulp, or equals it with a nonzero sticky bit or an odd kept part: that is round to
//! nearest even on the exact value, since the sticky bit is exactly "something nonzero below the dropped part".
//! A carry out of the top (kept part reaching 2^P) shifts by one more bit; the value is a power of two, so nothing
//! is lost. The encoding `k * 2^(P-1) + q` (exponent field `k + 1` for normal results, subnormals at `k = 0`) is
//! the float's bit pattern; one at or past the infinity pattern is the overflow to infinity. This is the unbounded
//! exponent rounding followed by the overflow check that IEEE 754 specifies, so the result is the correctly
//! rounded exact sum.
//!
//! Cost: a few integer operations per element and a pass over the limbs at the end; there is no allocation.
#![allow(dead_code)]

/// The exact fixed-point accumulator: `L` limbs of 32 digits, the value is `sum(limbs[i] * 2^(32 i))` in units of
/// the least subnormal.
#[derive(Clone)]
struct Exact<const L: usize> {
    limbs: [i64; L],
    /// Additions since the last carry pass.
    pending: u32,
}

impl<const L: usize> Exact<L> {
    const CARRY_EVERY: u32 = 1 << 30;

    fn new() -> Self {
        Exact { limbs: [0; L], pending: 0 }
    }

    /// Add `±m * 2^q` exactly (`m < 2^53`).
    #[inline]
    fn add(&mut self, neg: bool, m: u64, q: u32) {
        let i = (q / 32) as usize;
        let w = (m as u128) << (q % 32);
        let (a, b, c) = ((w as u32) as i64, ((w >> 32) as u32) as i64, (w >> 64) as i64);
        if neg {
            self.limbs[i] -= a;
            self.limbs[i + 1] -= b;
            self.limbs[i + 2] -= c;
        } else {
            self.limbs[i] += a;
            self.limbs[i + 1] += b;
            self.limbs[i + 2] += c;
        }
        self.pending += 1;
        if self.pending == Self::CARRY_EVERY {
            self.carry();
        }
    }

    /// Move every limb's carry into the next one: limbs `0..L-1` end in `[0, 2^32)`, the top limb keeps the sign.
    fn carry(&mut self) {
        for i in 0..L - 1 {
            let c = self.limbs[i] >> 32;
            self.limbs[i] -= c << 32;
            self.limbs[i + 1] += c;
        }
        self.pending = 0;
    }

    /// Round the exact value to `p` significand bits: `(negative, bit pattern without sign)`, or `None` for an exact
    /// zero. The pattern is `k * 2^(p-1) + q`; at or past `inf_bits` it is the overflow to infinity.
    fn round(&self, p: u32) -> Option<(bool, u64)> {
        let mut x = self.clone();
        x.carry();
        let neg = x.limbs[L - 1] < 0;
        if neg {
            for l in x.limbs.iter_mut() {
                *l = -*l;
            }
            x.carry();
        }
        let h = x.limbs.iter().rposition(|&l| l != 0)?;
        let limb = |j: isize| if j >= 0 { x.limbs[j as usize] as u128 } else { 0 };
        let h = h as isize;
        let top = (limb(h) << 64) | (limb(h - 1) << 32) | limb(h - 2);
        let sticky = h >= 3 && x.limbs[..(h - 2) as usize].iter().any(|&l| l != 0);
        // `top` weighs 2^e (in least-subnormal units); the result's least bit must weigh at least 2^0
        let e = 32 * (h - 2);
        let bits = 128 - top.leading_zeros() as isize;
        let s = (bits - p as isize).max(-e);
        debug_assert!(s > 0 && s < 128);
        let s = s as u32;
        let mut q = top >> s;
        let rem = top & ((1u128 << s) - 1);
        let half = 1u128 << (s - 1);
        let mut k = (e + s as isize) as u64;
        if rem > half || (rem == half && (sticky || q & 1 == 1)) {
            q += 1;
            if q == 1u128 << p {
                q >>= 1;
                k += 1;
            }
        }
        Some((neg, (k << (p - 1)) + q as u64))
    }
}

/// The sum of a sequence of `f64` (see the module documentation for the contract).
#[derive(Clone)]
pub struct F64Sum {
    exact: Exact<70>,
    first_nan: Option<f64>,
    pos_inf: bool,
    neg_inf: bool,
    all_neg_zero: bool,
}

impl Default for F64Sum {
    fn default() -> Self {
        Self::new()
    }
}

impl F64Sum {
    pub fn new() -> Self {
        F64Sum { exact: Exact::new(), first_nan: None, pos_inf: false, neg_inf: false, all_neg_zero: true }
    }

    #[inline]
    pub fn add(&mut self, x: f64) {
        let b = x.to_bits();
        let neg = b >> 63 == 1;
        let field = ((b >> 52) & 0x7ff) as u32;
        let frac = b & ((1u64 << 52) - 1);
        if b != 0x8000_0000_0000_0000 {
            self.all_neg_zero = false;
        }
        match field {
            0x7ff if frac != 0 => {
                if self.first_nan.is_none() {
                    self.first_nan = Some(x);
                }
            }
            0x7ff => {
                if neg {
                    self.neg_inf = true;
                } else {
                    self.pos_inf = true;
                }
            }
            0 if frac == 0 => {}
            0 => self.exact.add(neg, frac, 0),
            _ => self.exact.add(neg, frac | (1u64 << 52), field - 1),
        }
    }

    pub fn finish(&self) -> f64 {
        if let Some(n) = self.first_nan {
            return n;
        }
        match (self.pos_inf, self.neg_inf) {
            (true, true) => return f64::NAN,
            (true, false) => return f64::INFINITY,
            (false, true) => return f64::NEG_INFINITY,
            _ => {}
        }
        match self.exact.round(53) {
            None => {
                if self.all_neg_zero {
                    -0.0
                } else {
                    0.0
                }
            }
            Some((neg, bits)) => {
                let mag = bits.min(0x7ff0_0000_0000_0000);
                f64::from_bits(mag | (neg as u64) << 63)
            }
        }
    }
}

/// The sum of a sequence of `f32`, rounded to `f32` directly (never through `f64`).
#[derive(Clone)]
pub struct F32Sum {
    exact: Exact<12>,
    first_nan: Option<f32>,
    pos_inf: bool,
    neg_inf: bool,
    all_neg_zero: bool,
}

impl Default for F32Sum {
    fn default() -> Self {
        Self::new()
    }
}

impl F32Sum {
    pub fn new() -> Self {
        F32Sum { exact: Exact::new(), first_nan: None, pos_inf: false, neg_inf: false, all_neg_zero: true }
    }

    #[inline]
    pub fn add(&mut self, x: f32) {
        let b = x.to_bits();
        let neg = b >> 31 == 1;
        let field = (b >> 23) & 0xff;
        let frac = (b & ((1u32 << 23) - 1)) as u64;
        if b != 0x8000_0000 {
            self.all_neg_zero = false;
        }
        match field {
            0xff if frac != 0 => {
                if self.first_nan.is_none() {
                    self.first_nan = Some(x);
                }
            }
            0xff => {
                if neg {
                    self.neg_inf = true;
                } else {
                    self.pos_inf = true;
                }
            }
            0 if frac == 0 => {}
            0 => self.exact.add(neg, frac, 0),
            _ => self.exact.add(neg, frac | (1u64 << 23), field - 1),
        }
    }

    pub fn finish(&self) -> f32 {
        if let Some(n) = self.first_nan {
            return n;
        }
        match (self.pos_inf, self.neg_inf) {
            (true, true) => return f32::NAN,
            (true, false) => return f32::INFINITY,
            (false, true) => return f32::NEG_INFINITY,
            _ => {}
        }
        match self.exact.round(24) {
            None => {
                if self.all_neg_zero {
                    -0.0
                } else {
                    0.0
                }
            }
            Some((neg, bits)) => {
                let mag = bits.min(0x7f80_0000) as u32;
                f32::from_bits(mag | (neg as u32) << 31)
            }
        }
    }
}

/// The correctly rounded sum of `xs` (module documentation).
pub fn sum_f64<I: IntoIterator<Item = f64>>(xs: I) -> f64 {
    let mut s = F64Sum::new();
    for x in xs {
        s.add(x);
    }
    s.finish()
}

/// The correctly rounded `f32` sum of `xs` (module documentation).
pub fn sum_f32<I: IntoIterator<Item = f32>>(xs: I) -> f32 {
    let mut s = F32Sum::new();
    for x in xs {
        s.add(x);
    }
    s.finish()
}

/// A type `sum()` can produce from items `A`: floats through the exact sum above, integers and durations by their
/// own (exact, overflow-checked) addition.
pub trait WjSum<A = Self>: Sized {
    fn wj_sum_of<I: Iterator<Item = A>>(items: I) -> Self;
}

impl WjSum<f64> for f64 {
    fn wj_sum_of<I: Iterator<Item = f64>>(items: I) -> f64 {
        sum_f64(items)
    }
}
impl<'a> WjSum<&'a f64> for f64 {
    fn wj_sum_of<I: Iterator<Item = &'a f64>>(items: I) -> f64 {
        sum_f64(items.copied())
    }
}
impl WjSum<f32> for f32 {
    fn wj_sum_of<I: Iterator<Item = f32>>(items: I) -> f32 {
        sum_f32(items)
    }
}
impl<'a> WjSum<&'a f32> for f32 {
    fn wj_sum_of<I: Iterator<Item = &'a f32>>(items: I) -> f32 {
        sum_f32(items.copied())
    }
}

macro_rules! wj_sum_by_std {
    ($($t:ty),*) => {$(
        impl WjSum<$t> for $t {
            fn wj_sum_of<I: Iterator<Item = $t>>(items: I) -> $t {
                items.sum()
            }
        }
        impl<'a> WjSum<&'a $t> for $t {
            fn wj_sum_of<I: Iterator<Item = &'a $t>>(items: I) -> $t {
                items.sum()
            }
        }
    )*};
}
wj_sum_by_std!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, std::time::Duration);

/// A float item type: `sum()` of an iterator of these is the correctly rounded sum.
pub trait WjFloatItem: Sized {
    type Out;
    fn wj_sum_items<I: Iterator<Item = Self>>(items: I) -> Self::Out;
}

impl WjFloatItem for f64 {
    type Out = f64;
    fn wj_sum_items<I: Iterator<Item = f64>>(items: I) -> f64 {
        sum_f64(items)
    }
}
impl<'a> WjFloatItem for &'a f64 {
    type Out = f64;
    fn wj_sum_items<I: Iterator<Item = &'a f64>>(items: I) -> f64 {
        sum_f64(items.copied())
    }
}
impl WjFloatItem for f32 {
    type Out = f32;
    fn wj_sum_items<I: Iterator<Item = f32>>(items: I) -> f32 {
        sum_f32(items)
    }
}
impl<'a> WjFloatItem for &'a f32 {
    type Out = f32;
    fn wj_sum_items<I: Iterator<Item = &'a f32>>(items: I) -> f32 {
        sum_f32(items.copied())
    }
}

/// Compiled programs: `iter.sum()` is emitted as `WjSumProbe(iter).wj_sum()`. Method lookup tries the receiver by
/// value first, where [`WjSumFloat`] applies exactly when the items are floats; otherwise it reaches `&mut` of the
/// probe, where [`WjSumStd`] is Rust's own `Sum` (integers, durations, user types, generic code). The choice is made
/// by rustc from the item type, so no type guess in the compiler can route a float sum the wrong way.
pub struct WjSumProbe<I>(pub I);

/// The float arm of [`WjSumProbe`].
pub trait WjSumFloat {
    type Out;
    fn wj_sum(self) -> Self::Out;
}

impl<I: Iterator> WjSumFloat for WjSumProbe<I>
where
    I::Item: WjFloatItem,
{
    type Out = <I::Item as WjFloatItem>::Out;
    fn wj_sum(self) -> Self::Out {
        <I::Item as WjFloatItem>::wj_sum_items(self.0)
    }
}

/// The non-float arm of [`WjSumProbe`]: Rust's `Sum`.
pub trait WjSumStd {
    type Item;
    fn wj_sum<S: std::iter::Sum<Self::Item>>(self) -> S;
}

impl<I: Iterator> WjSumStd for &mut WjSumProbe<I> {
    type Item = I::Item;
    fn wj_sum<S: std::iter::Sum<I::Item>>(self) -> S {
        self.0.by_ref().sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_cases() {
        assert_eq!(sum_f64([1e17, 1.0, -1e17]), 1.0);
        assert_eq!(sum_f64(std::iter::empty()).to_bits(), (-0.0f64).to_bits());
        assert_eq!(sum_f32([1e8, 1.0, -1e8]), 1.0);
        assert_eq!(sum_f64([f64::MAX, f64::MAX, -f64::MAX]), f64::MAX);
        assert_eq!(sum_f64([f64::MAX, f64::MAX]), f64::INFINITY);
        assert_eq!(sum_f64([f64::INFINITY, f64::NEG_INFINITY]).to_bits(), f64::NAN.to_bits());
        assert_eq!(sum_f64([-0.0, -0.0]).to_bits(), (-0.0f64).to_bits());
        assert_eq!(sum_f64([-0.0, 0.0]).to_bits(), 0);
        assert_eq!(sum_f64([1.0, -1.0]).to_bits(), 0);
        let a = f64::from_bits(0x7ff8_0000_0000_0001);
        let b = f64::from_bits(0xfff8_0000_0000_0002);
        assert_eq!(sum_f64([1.0, a, b]).to_bits(), a.to_bits());
        // a tie: 1 + 2^-53 is half-way between 1 and 1 + 2^-52 (even: 1); one more tiny term breaks it upward
        assert_eq!(sum_f64([1.0, 2f64.powi(-53)]), 1.0);
        assert_eq!(sum_f64([1.0, 2f64.powi(-53), 2f64.powi(-1000)]), 1.0 + 2f64.powi(-52));
        assert_eq!(sum_f64([f64::from_bits(1), f64::from_bits(1)]).to_bits(), 2);
        let v = vec![0.1f64, 0.2, 0.3];
        assert_eq!(WjSumProbe(v.iter()).wj_sum(), 0.6);
        let f: f32 = WjSumProbe([1e8f32, 1.0, -1e8].into_iter()).wj_sum();
        assert_eq!(f, 1.0);
        let i: i64 = WjSumProbe(vec![1i64, 2, 3].into_iter()).wj_sum();
        assert_eq!(i, 6);
        let d: std::time::Duration = WjSumProbe([std::time::Duration::from_millis(5)].iter()).wj_sum();
        assert_eq!(d.as_millis(), 5);
    }
}
