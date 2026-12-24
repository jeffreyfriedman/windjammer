//! The two OCP 8-bit float formats, storage only: conversions in and out, no arithmetic (Tradewind design 02 §5).
//! `F8E4M3` is the variant without infinities ("E4M3FN": bias 7, largest finite 448, NaN `S.1111.111`); `F8E5M2`
//! follows the IEEE pattern (bias 15, infinities, largest finite 57344).

use crate::format::{Format, E4M3, E5M2, F16, F32, F64};
use crate::{Rounding, F16 as Half};

macro_rules! f8_type {
    ($name:ident, $fmt:expr, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        pub struct $name(u8);

        impl $name {
            const FMT: Format = $fmt;

            pub const fn from_bits(bits: u8) -> $name {
                $name(bits)
            }
            /// Storage types compare by bit pattern (`==` is bit equality, as for any byte).
            pub const fn to_bits(self) -> u8 {
                self.0
            }
            pub fn from_f32(x: f32, rounding: Rounding) -> $name {
                $name(F32.convert(Self::FMT, x.to_bits() as u64, rounding) as u8)
            }
            pub fn from_f64(x: f64, rounding: Rounding) -> $name {
                $name(F64.convert(Self::FMT, x.to_bits(), rounding) as u8)
            }
            pub fn from_f16(x: Half, rounding: Rounding) -> $name {
                $name(F16.convert(Self::FMT, x.to_bits() as u64, rounding) as u8)
            }
            /// Exact.
            pub fn to_f16(self) -> Half {
                Half::from_bits(Self::FMT.convert(F16, self.0 as u64, Rounding::NearestEven) as u16)
            }
            /// Exact.
            pub fn to_f32(self) -> f32 {
                f32::from_bits(Self::FMT.convert(F32, self.0 as u64, Rounding::NearestEven) as u32)
            }
            /// Exact.
            pub fn to_f64(self) -> f64 {
                f64::from_bits(Self::FMT.convert(F64, self.0 as u64, Rounding::NearestEven))
            }
            pub fn is_nan(self) -> bool {
                Self::FMT.is_nan(self.0 as u64)
            }
        }
    };
}

f8_type!(
    F8E4M3,
    E4M3,
    "An OCP 8-bit float, E4M3 without infinities, held as its bit pattern. Storage only."
);
f8_type!(
    F8E5M2,
    E5M2,
    "An OCP 8-bit float, E5M2, held as its bit pattern. Storage only."
);
