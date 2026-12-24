//! `F16`: IEEE 754-2019 binary16, with correctly rounded arithmetic in integer arithmetic.

use crate::format::{Class, BF16, F16 as FMT, F32, F64};
use crate::{Bf16, Rounding};
use std::cmp::Ordering;
use std::ops::{Add, Div, Mul, Neg, Sub};

/// An IEEE 754-2019 binary16 value, held as its bit pattern.
#[derive(Clone, Copy, Debug, Default)]
pub struct F16(u16);

/// The significand of a finite nonzero `F16`, shifted so its leading bit is bit 10, and the matching exponent.
fn normalized(sig: u64, exp: i32) -> (u64, i32) {
    let shift = sig.leading_zeros() as i32 - (63 - 10);
    (sig << shift, exp - shift)
}

/// The integer square root of `n` and whether it was inexact.
fn isqrt(n: u64) -> (u64, bool) {
    let mut root = 0u64;
    let mut rem = n;
    let mut bit = 1u64 << 62;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        if rem >= root + bit {
            rem -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    (root, rem != 0)
}

impl F16 {
    pub const ZERO: F16 = F16(0x0000);
    pub const NEG_ZERO: F16 = F16(0x8000);
    pub const ONE: F16 = F16(0x3C00);
    pub const INFINITY: F16 = F16(0x7C00);
    pub const NEG_INFINITY: F16 = F16(0xFC00);
    /// The default NaN: positive, quiet, zero payload.
    pub const NAN: F16 = F16(FMT.default_nan() as u16);
    /// The largest finite value, 65504.
    pub const MAX: F16 = F16(0x7BFF);
    /// The smallest positive normal value, 2^-14.
    pub const MIN_POSITIVE: F16 = F16(0x0400);
    /// The smallest positive subnormal value, 2^-24.
    pub const MIN_POSITIVE_SUBNORMAL: F16 = F16(0x0001);

    pub const fn from_bits(bits: u16) -> F16 {
        F16(bits)
    }
    pub const fn to_bits(self) -> u16 {
        self.0
    }

    fn wrap(bits: u64) -> F16 {
        F16(bits as u16)
    }
    fn bits(self) -> u64 {
        self.0 as u64
    }

    pub fn from_f32(x: f32, rounding: Rounding) -> F16 {
        F16::wrap(F32.convert(FMT, x.to_bits() as u64, rounding))
    }
    pub fn from_f64(x: f64, rounding: Rounding) -> F16 {
        F16::wrap(F64.convert(FMT, x.to_bits(), rounding))
    }
    pub fn from_bf16(x: Bf16, rounding: Rounding) -> F16 {
        F16::wrap(BF16.convert(FMT, x.to_bits() as u64, rounding))
    }
    /// Exact.
    pub fn to_f32(self) -> f32 {
        f32::from_bits(FMT.convert(F32, self.bits(), Rounding::NearestEven) as u32)
    }
    /// Exact.
    pub fn to_f64(self) -> f64 {
        f64::from_bits(FMT.convert(F64, self.bits(), Rounding::NearestEven))
    }

    pub fn is_nan(self) -> bool {
        FMT.is_nan(self.bits())
    }
    pub fn is_infinite(self) -> bool {
        FMT.classify(self.bits()) == Class::Inf
    }
    pub fn is_finite(self) -> bool {
        matches!(
            FMT.classify(self.bits()),
            Class::Zero | Class::Finite { .. }
        )
    }
    pub fn is_sign_negative(self) -> bool {
        FMT.is_negative(self.bits())
    }

    /// Clears the sign bit only (NaN payloads untouched).
    pub fn abs(self) -> F16 {
        F16(self.0 & 0x7FFF)
    }
    /// IEEE 754-2019 minimumNumber.
    pub fn min(self, other: F16) -> F16 {
        F16::wrap(FMT.min_max(self.bits(), other.bits(), false))
    }
    /// IEEE 754-2019 maximumNumber.
    pub fn max(self, other: F16) -> F16 {
        F16::wrap(FMT.min_max(self.bits(), other.bits(), true))
    }

    fn add_impl(self, rhs: F16) -> F16 {
        if let Some(nan) = FMT.nan_operand(self.bits(), rhs.bits()) {
            return F16::wrap(nan);
        }
        let (a, b) = (self.bits(), rhs.bits());
        let (na, nb) = (FMT.is_negative(a), FMT.is_negative(b));
        match (FMT.classify(a), FMT.classify(b)) {
            (Class::Inf, Class::Inf) if na != nb => F16::NAN,
            (Class::Inf, _) => self,
            (_, Class::Inf) => rhs,
            (Class::Zero, Class::Zero) => F16::wrap(if na && nb { FMT.sign_bit() } else { 0 }),
            (Class::Zero, _) => rhs,
            (_, Class::Zero) => self,
            (Class::Finite { sig: sa, exp: ea }, Class::Finite { sig: sb, exp: eb }) => {
                // Exact: the exponents differ by at most 29 and the significands have 11 bits.
                let e = ea.min(eb);
                let va = (sa << (ea - e)) as i64 * if na { -1 } else { 1 };
                let vb = (sb << (eb - e)) as i64 * if nb { -1 } else { 1 };
                let sum = va + vb;
                F16::wrap(FMT.round_pack(
                    sum < 0,
                    sum.unsigned_abs(),
                    e,
                    false,
                    Rounding::NearestEven,
                ))
            }
            (Class::Nan, _) | (_, Class::Nan) => unreachable!("NaN operands are handled first"),
        }
    }

    fn sub_impl(self, rhs: F16) -> F16 {
        if let Some(nan) = FMT.nan_operand(self.bits(), rhs.bits()) {
            return F16::wrap(nan);
        }
        self.add_impl(-rhs)
    }

    fn mul_impl(self, rhs: F16) -> F16 {
        if let Some(nan) = FMT.nan_operand(self.bits(), rhs.bits()) {
            return F16::wrap(nan);
        }
        let negative = self.is_sign_negative() != rhs.is_sign_negative();
        let sign = if negative { FMT.sign_bit() } else { 0 };
        match (FMT.classify(self.bits()), FMT.classify(rhs.bits())) {
            (Class::Inf, Class::Zero) | (Class::Zero, Class::Inf) => F16::NAN,
            (Class::Inf, _) | (_, Class::Inf) => F16::wrap(sign | F16::INFINITY.bits()),
            (Class::Zero, _) | (_, Class::Zero) => F16::wrap(sign),
            (Class::Finite { sig: sa, exp: ea }, Class::Finite { sig: sb, exp: eb }) => {
                F16::wrap(FMT.round_pack(negative, sa * sb, ea + eb, false, Rounding::NearestEven))
            }
            (Class::Nan, _) | (_, Class::Nan) => unreachable!("NaN operands are handled first"),
        }
    }

    fn div_impl(self, rhs: F16) -> F16 {
        if let Some(nan) = FMT.nan_operand(self.bits(), rhs.bits()) {
            return F16::wrap(nan);
        }
        let negative = self.is_sign_negative() != rhs.is_sign_negative();
        let sign = if negative { FMT.sign_bit() } else { 0 };
        match (FMT.classify(self.bits()), FMT.classify(rhs.bits())) {
            (Class::Inf, Class::Inf) | (Class::Zero, Class::Zero) => F16::NAN,
            (Class::Inf, _) | (_, Class::Zero) => F16::wrap(sign | F16::INFINITY.bits()),
            (Class::Zero, _) | (_, Class::Inf) => F16::wrap(sign),
            (Class::Finite { sig: sa, exp: ea }, Class::Finite { sig: sb, exp: eb }) => {
                // Both significands in [2^10, 2^11): the quotient has 13 or 14 bits, two or more below the 11
                // kept, and the remainder decides the sticky bit.
                let (sa, ea) = normalized(sa, ea);
                let (sb, eb) = normalized(sb, eb);
                let num = sa << 13;
                let quotient = num / sb;
                let rem = num % sb;
                let sticky = rem != 0;
                F16::wrap(FMT.round_pack(
                    negative,
                    quotient,
                    ea - eb - 13,
                    sticky,
                    Rounding::NearestEven,
                ))
            }
            (Class::Nan, _) | (_, Class::Nan) => unreachable!("NaN operands are handled first"),
        }
    }

    /// Correctly rounded square root. `sqrt(-0)` is `-0`; a negative nonzero value gives the default NaN.
    pub fn sqrt(self) -> F16 {
        if self.is_nan() {
            return F16::wrap(FMT.quiet(self.bits()));
        }
        match FMT.classify(self.bits()) {
            Class::Zero => self,
            _ if self.is_sign_negative() => F16::NAN,
            Class::Inf => self,
            Class::Finite { sig, exp } => {
                // sig * 2^exp = (sig << s) * 2^(exp - s) with exp - s even and sig << s in [2^26, 2^28), so the
                // root has 14 bits, three below the 11 kept.
                let (sig, exp) = normalized(sig, exp);
                let s = if (exp - 16).rem_euclid(2) == 0 {
                    16
                } else {
                    17
                };
                let (root, inexact) = isqrt(sig << s);
                F16::wrap(FMT.round_pack(
                    false,
                    root,
                    (exp - s) / 2,
                    inexact,
                    Rounding::NearestEven,
                ))
            }
            Class::Nan => unreachable!("NaN is handled first"),
        }
    }
}

impl Add for F16 {
    type Output = F16;
    fn add(self, rhs: F16) -> F16 {
        self.add_impl(rhs)
    }
}
impl Sub for F16 {
    type Output = F16;
    fn sub(self, rhs: F16) -> F16 {
        self.sub_impl(rhs)
    }
}
impl Mul for F16 {
    type Output = F16;
    fn mul(self, rhs: F16) -> F16 {
        self.mul_impl(rhs)
    }
}
impl Div for F16 {
    type Output = F16;
    fn div(self, rhs: F16) -> F16 {
        self.div_impl(rhs)
    }
}
/// Flips the sign bit only (NaN payloads untouched).
impl Neg for F16 {
    type Output = F16;
    fn neg(self) -> F16 {
        F16(self.0 ^ 0x8000)
    }
}

/// IEEE equality: NaN is unequal to everything, `-0 == +0`. Compare `to_bits` to tell those apart.
impl PartialEq for F16 {
    fn eq(&self, other: &F16) -> bool {
        FMT.compare(self.bits(), other.bits()) == Some(Ordering::Equal)
    }
}
impl PartialOrd for F16 {
    fn partial_cmp(&self, other: &F16) -> Option<Ordering> {
        FMT.compare(self.bits(), other.bits())
    }
}
