//! Bit-exact narrow float scalars: [`F16`] (IEEE 754-2019 binary16), [`Bf16`], [`F8E4M3`] and [`F8E5M2`].
//!
//! Every value is a bit pattern. Conversions and `F16` arithmetic are computed in integer arithmetic only, so the
//! results do not depend on the host FPU, its flush-to-zero or rounding state, or the compiler. These types are the
//! CPU exact semantics that device code is compared against bit for bit.
//!
//! # Rounding
//!
//! Every narrowing conversion takes a named [`Rounding`]: `NearestEven` (IEEE roundTiesToEven), `TowardZero`, or
//! `Stochastic(bits)`, where the caller supplies the 32 random bits, so the crate stays pure. A stochastic rounding
//! rounds away from zero exactly when `bits < floor(f * 2^32)`, where `f` in `[0, 1)` is the fraction of the gap
//! between the two neighboring representable values that the exact value has covered past the one nearer zero; an
//! exactly representable value never moves. Widening conversions are exact and take no rounding. Arithmetic rounds
//! to nearest, ties to even.
//!
//! Overflow follows IEEE 754: a result beyond the largest finite value becomes infinity under `NearestEven` and
//! `Stochastic`, and the largest finite value under `TowardZero`. `F8E4M3` has no infinity: where another format
//! would give infinity it gives its NaN (the OCP 8-bit "non-saturating" conversion), and an infinite input converts
//! to NaN.
//!
//! # Subnormals and signed zero
//!
//! Subnormals are always preserved, in inputs and results; nothing is flushed. Signed zero is significant: an exact
//! zero sum or difference of nonzero operands is `+0`, `-0 + -0` is `-0`, a product or quotient takes the XOR of the
//! operand signs, `sqrt(-0)` is `-0`, and a nonzero value that rounds to zero keeps its sign.
//!
//! # NaN rules
//!
//! The quiet bit is the most significant mantissa bit; the payload is the mantissa bits below it.
//!
//! - **Conversion** of a NaN gives a quiet NaN of the same sign. Its payload is the source payload aligned at the
//!   most significant end: zero-extended when the target mantissa is wider, truncated when it is narrower. A
//!   signaling NaN is quieted. `F8E4M3` has one NaN per sign (`S.1111.111`): every NaN converts to it, and it
//!   converts out as a quiet NaN with an all-ones payload.
//! - **Arithmetic** (`+`, `-`, `*`, `/`, `sqrt`) with a NaN operand returns the first NaN operand in operand order
//!   (left, then right), quieted, with its sign and payload kept. `a - b` with a NaN `b` returns `b` quieted, never
//!   with its sign flipped.
//! - **Invalid operations** with no NaN operand (`inf - inf`, `0 * inf`, `0 / 0`, `inf / inf`, `sqrt` of a negative
//!   nonzero value) return the default NaN: positive, quiet, zero payload (`F16` `0x7E00`, `Bf16` `0x7FC0`).
//! - **`neg` and `abs`** change only the sign bit, NaN included; the payload and the quiet bit are untouched.
//! - **`min` and `max`** are IEEE 754-2019 `minimumNumber` and `maximumNumber`: a NaN operand is ignored in favor of
//!   a number, two NaNs give the first one quieted, and `-0` orders below `+0`.
//! - **Comparisons** are IEEE: NaN is unordered (every comparison false, `!=` true) and `-0 == +0`. To tell zeros or
//!   NaNs apart, compare [`F16::to_bits`].
//!
//! # Formats
//!
//! | Type | Sign, exponent, mantissa bits | Bias | Infinity | NaN | Largest finite |
//! |---|---|---|---|---|---|
//! | `F16` | 1, 5, 10 | 15 | yes | exponent all ones, mantissa nonzero | 65504 |
//! | `Bf16` | 1, 8, 7 | 127 | yes | exponent all ones, mantissa nonzero | about 3.39e38 |
//! | `F8E4M3` | 1, 4, 3 | 7 | no | `S.1111.111` only | 448 |
//! | `F8E5M2` | 1, 5, 2 | 15 | yes | exponent all ones, mantissa nonzero | 57344 |
//!
//! `F16` has add, sub, mul, div, sqrt, min, max, comparisons, neg and abs, each correctly rounded. `Bf16` has the
//! same set, each computed in `f32` and rounded once to `Bf16` (for these operations that equals the correctly
//! rounded result, since 24 >= 2 * 8 + 2). The two `f8` formats are storage only: conversions in and out.

mod bf16;
mod f16;
mod f8;
mod format;
mod rounding;

pub use bf16::Bf16;
pub use f16::F16;
pub use f8::{F8E4M3, F8E5M2};
pub use rounding::Rounding;
