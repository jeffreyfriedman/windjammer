//! The named roundings of narrowing conversions.

/// How a narrowing conversion picks between the two representable neighbors of an exact value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rounding {
    /// Round to the nearest value; on an exact tie, to the one with an even mantissa (IEEE roundTiesToEven).
    NearestEven,
    /// Round to the neighbor nearer zero (IEEE roundTowardZero); overflow gives the largest finite value.
    TowardZero,
    /// Round away from zero exactly when the bits are below `floor(f * 2^32)`, where `f` is the fraction of the gap
    /// between the neighbors covered past the one nearer zero. The caller supplies the random bits.
    Stochastic(u32),
}
