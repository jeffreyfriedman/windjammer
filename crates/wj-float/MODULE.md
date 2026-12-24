# crates/wj-float

## Purpose
Narrow float scalars for Tradewind and GPU offload: f16 (IEEE binary16), bf16, and the OCP 8-bit floats f8e4m3 (E4M3FN) and f8e5m2. Each is held as its bit pattern, with conversions under named roundings (Tradewind S0-1).

## Inputs/Outputs
In: f32/f64 values, bit patterns, and a `Rounding` (`NearestEven`, `TowardZero`, or `Stochastic(bits)` with caller-supplied random bits). Out: narrow bit patterns, exact widenings to f32/f64, and f16/bf16 arithmetic results.

## Invariants
- Widening is exact. Narrowing rounds once, from the exact value, never through an intermediate format.
- Subnormals are preserved: no flush to zero, on input or output.
- Signed zero is significant; tests compare bits, never values.
- NaN: the first NaN operand is returned quieted with its sign and payload; invalid operations give the positive default NaN; conversions keep the top of the payload. E4M3 has one NaN and no infinity (overflow gives NaN). The module doc in `src/lib.rs` is the full rule set.
- f16 arithmetic is exact integer soft-float, rounded once to nearest-even. bf16 arithmetic is computed in f32 and rounded once to bf16.
- f8 types are storage only: no arithmetic.

## Owns
The bit layouts, the shared rounding core (`src/format.rs`, `Format::round_pack` / `convert`), the NaN and signed-zero rules, IEEE comparisons, and minimumNumber/maximumNumber min/max.

## Never decides
Which precision a kernel uses, accumulation order, or reduction identities such as the empty-sum -0.0. Callers in Tradewind and GPU offload own those.

## Allowed imports
`core`/`std` only. This is a leaf crate with no dependencies; it must never depend on the compiler or runtime crates.

## Entry points
`F16`, `Bf16`, `F8E4M3`, `F8E5M2` and `Rounding`, re-exported from `src/lib.rs`.

## Tests
`cargo test -p wj-float --locked`. `tests/gate.rs` checks the crate against an independent f64 table reference in `tests/common/mod.rs`: exhaustive over every f16, bf16 and f8 pattern, plus every rounding midpoint and its neighbors, f16 sqrt over every pattern, and f16/bf16 binary operations on an edge corpus and seeded random pairs. `scripts/verify-wj-float-mutations.sh` plants eight bugs, among them half-away-from-zero rounding, flushed subnormals and an unrounded bf16 add, and each must turn its named test red.
