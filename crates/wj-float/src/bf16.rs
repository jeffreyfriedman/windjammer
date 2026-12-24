//! `Bf16`: the bfloat16 format (the top half of an IEEE binary32). Elementwise arithmetic is computed in `f32` and
//! rounded once to `Bf16`, nearest even (Tradewind design 02 §5).

use crate::format::{Class, BF16 as FMT, F16, F32, F64};
use crate::{Rounding, F16 as Half};
use std::cmp::Ordering;
use std::ops::{Add, Div, Mul, Neg, Sub};

/// A bfloat16 value, held as its bit pattern.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bf16(u16);

impl Bf16 {
    pub const ZERO: Bf16 = Bf16(0x0000);
    pub const NEG_ZERO: Bf16 = Bf16(0x8000);
    pub const ONE: Bf16 = Bf16(0x3F80);
    pub const INFINITY: Bf16 = Bf16(0x7F80);
    pub const NEG_INFINITY: Bf16 = Bf16(0xFF80);
    /// The default NaN: positive, quiet, zero payload.
    pub const NAN: Bf16 = Bf16(FMT.default_nan() as u16);
    /// The largest finite value.
    pub const MAX: Bf16 = Bf16(0x7F7F);
    /// The smallest positive normal value, 2^-126.
    pub const MIN_POSITIVE: Bf16 = Bf16(0x0080);
    /// The smallest positive subnormal value, 2^-133.
    pub const MIN_POSITIVE_SUBNORMAL: Bf16 = Bf16(0x0001);

    pub const fn from_bits(bits: u16) -> Bf16 {
        Bf16(bits)
    }
    pub const fn to_bits(self) -> u16 {
        self.0
    }

    fn wrap(bits: u64) -> Bf16 {
        Bf16(bits as u16)
    }
    fn bits(self) -> u64 {
        self.0 as u64
    }

    pub fn from_f32(x: f32, rounding: Rounding) -> Bf16 {
        Bf16::wrap(F32.convert(FMT, x.to_bits() as u64, rounding))
    }
    pub fn from_f64(x: f64, rounding: Rounding) -> Bf16 {
        Bf16::wrap(F64.convert(FMT, x.to_bits(), rounding))
    }
    pub fn from_f16(x: Half, rounding: Rounding) -> Bf16 {
        Bf16::wrap(F16.convert(FMT, x.to_bits() as u64, rounding))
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
    pub fn abs(self) -> Bf16 {
        Bf16(self.0 & 0x7FFF)
    }
    /// IEEE 754-2019 minimumNumber.
    pub fn min(self, other: Bf16) -> Bf16 {
        Bf16::wrap(FMT.min_max(self.bits(), other.bits(), false))
    }
    /// IEEE 754-2019 maximumNumber.
    pub fn max(self, other: Bf16) -> Bf16 {
        Bf16::wrap(FMT.min_max(self.bits(), other.bits(), true))
    }

    /// The `f32` result of an operation whose operands were not NaN, rounded once to `Bf16`. A NaN here comes from
    /// an invalid operation and becomes the default NaN, whatever NaN the host produced.
    fn from_f32_result(x: f32) -> Bf16 {
        if x.is_nan() {
            return Bf16::NAN;
        }
        Bf16::from_f32(x, Rounding::NearestEven)
    }

    fn add_impl(self, rhs: Bf16) -> Bf16 {
        if let Some(nan) = FMT.nan_operand(self.bits(), rhs.bits()) {
            return Bf16::wrap(nan);
        }
        let sum = self.to_f32() + rhs.to_f32();
        Bf16::from_f32_result(sum)
    }
    fn sub_impl(self, rhs: Bf16) -> Bf16 {
        if let Some(nan) = FMT.nan_operand(self.bits(), rhs.bits()) {
            return Bf16::wrap(nan);
        }
        Bf16::from_f32_result(self.to_f32() - rhs.to_f32())
    }
    fn mul_impl(self, rhs: Bf16) -> Bf16 {
        if let Some(nan) = FMT.nan_operand(self.bits(), rhs.bits()) {
            return Bf16::wrap(nan);
        }
        Bf16::from_f32_result(self.to_f32() * rhs.to_f32())
    }
    fn div_impl(self, rhs: Bf16) -> Bf16 {
        if let Some(nan) = FMT.nan_operand(self.bits(), rhs.bits()) {
            return Bf16::wrap(nan);
        }
        Bf16::from_f32_result(self.to_f32() / rhs.to_f32())
    }
    /// `sqrt(-0)` is `-0`; a negative nonzero value gives the default NaN.
    pub fn sqrt(self) -> Bf16 {
        if self.is_nan() {
            return Bf16::wrap(FMT.quiet(self.bits()));
        }
        Bf16::from_f32_result(self.to_f32().sqrt())
    }
}

impl Add for Bf16 {
    type Output = Bf16;
    fn add(self, rhs: Bf16) -> Bf16 {
        self.add_impl(rhs)
    }
}
impl Sub for Bf16 {
    type Output = Bf16;
    fn sub(self, rhs: Bf16) -> Bf16 {
        self.sub_impl(rhs)
    }
}
impl Mul for Bf16 {
    type Output = Bf16;
    fn mul(self, rhs: Bf16) -> Bf16 {
        self.mul_impl(rhs)
    }
}
impl Div for Bf16 {
    type Output = Bf16;
    fn div(self, rhs: Bf16) -> Bf16 {
        self.div_impl(rhs)
    }
}
/// Flips the sign bit only (NaN payloads untouched).
impl Neg for Bf16 {
    type Output = Bf16;
    fn neg(self) -> Bf16 {
        Bf16(self.0 ^ 0x8000)
    }
}

/// IEEE equality: NaN is unequal to everything, `-0 == +0`. Compare `to_bits` to tell those apart.
impl PartialEq for Bf16 {
    fn eq(&self, other: &Bf16) -> bool {
        FMT.compare(self.bits(), other.bits()) == Some(Ordering::Equal)
    }
}
impl PartialOrd for Bf16 {
    fn partial_cmp(&self, other: &Bf16) -> Option<Ordering> {
        FMT.compare(self.bits(), other.bits())
    }
}
