---
status: proposed
last_verified: 59fecff0
---
# ADR-0052: Automatic offload in compiled builds, bit-exact or not at all

- **Status:** Proposed (awaiting owner decision)
- **Date:** 2026-12-24
- **Related:** [ADR-0007](0007-target-tiers-conformance.md) (identical output on every backend),
  [ADR-0017](0017-semantic-ir-for-all-backends.md) (backends read facts, never re-decide),
  [ADR-0022](0022-interpret-by-default.md) (interpreted == compiled), [ADR-0039](0039-stdlib-one-way.md) (one way to
  do it), `src/codegen/rust/simd_transform.rs`, `src/analyzer/simd_loops.rs`,
  `tests/interpreter_f32_compiled_bits_test.rs`

## Context

The interpreter's GPU offload decides which counted loops qualify for a kernel by declaration, never by spelling
(`src/interpreter/resolved/jit/offload.rs`), and an offloaded loop must return the scalar loop's bits or stay on the
CPU. Its design ruled that `wj build` does not offload, for now (interpreter offload design, section 9, rule 8):
compiled code stays on the CPU, and the kernel IR can feed compiled builds later under its own ADR. This is that ADR.

Compiled code already had one automatic SIMD path, and it was not exact. `simd_transform` emitted, for any Rust-target
loop shaped `acc += a[i] * b[i]` over `0..n`, a 4-lane (NEON, SSE) or 8-lane (AVX) accumulator summed at the end. That
reassociates the float sum: the compiled result differed in its bits from the interpreter and from the order the
source states (mixed magnitudes, the sign of a zero sum, which NaN wins). The pattern was matched by shape alone, so
the same loop over `f64` or integers emitted `f32` intrinsics that rustc rejects. The path is removed with this ADR;
the loop is emitted as the scalar loop it is.

## Decision

1. **`wj build` offloads eligible loops automatically.** Eligibility is decided at build from declarations and
   published as one target-independent fact per loop; the interpreter reads the same fact, so both engines give one
   verdict per loop. The tier (scalar, SIMD, multicore, GPU) is chosen at run time inside the binary from the trip
   count, the device and a calibration record, with the cost model shared with the interpreter.
2. **Exactness rule.** Every tier gives the scalar loop's bits, interpreted or compiled, NaN payloads included, or
   the loop stays scalar. No pass reassociates, contracts (`a * b + c` into a fused multiply-add) or sets fast-math
   flags. Relaxing this needs an explicit tolerance opt-in written in the source; none exists, and adding one needs
   its own ADR.
3. **Sums mean what the source says.** A loop accumulation (`s += x[i]`, `acc = acc + a[i] * b[i]`) and `fold` are
   left to right as written, one rounding per step: that is the only order they have, and no tier splits them over
   lanes. The std float `sum()` is the correctly rounded sum of its elements, independent of order, so any tier may
   compute it any way and still give the same bits; the smallest-index NaN wins and an empty `sum()` is -0.0.
   Reductions are offloaded only through `sum()`. Integer reductions are exact and unaffected.
4. **The scalar loop is always emitted** and is the fallback for every refusal and failure. Without a hardware GPU
   (sandboxes, CI, servers) the CPU tiers run silently. f64 runs on a device only with native f64, never emulated or
   narrowed. `WJ_OFFLOAD=off` runs scalar everywhere; `WJ_OFFLOAD=cpu` disables the GPU tier.
5. **A program with no eligible loop pays nothing:** no runtime feature, no thread pool, no GPU dependency, and its
   generated `Cargo.toml` is unchanged. `[build] offload = "auto" | "cpu" | "off"` selects the tiers; whether the
   default links the GPU runtime is decided separately, once its build weight is measured.
6. This supersedes the interpreter offload design's rule that `wj build` does not offload.

## Options

### A. Accept: compiled builds offload on every tier under the exactness rule (recommended)
Compiled programs get the same automatic speed-ups as interpreted ones, with results that never depend on the tier,
the machine or the engine.

### B. Accept the CPU tiers (SIMD, multicore) now, the GPU tier later
Keeps the GPU runtime out of compiled builds until its weight is measured. The exactness rule is the same.

### C. Keep compiled builds scalar
Simplest; compiled programs stay slower than interpreted ones on eligible loops. The reassociating dot product stays
removed under every option.

## Consequences

- Done with this ADR: the dot-product reduction of `simd_transform` and its pattern in `analyzer/simd_loops.rs` are
  removed. The element-wise `f32` array-add pattern stays: each lane computes what the scalar loop computes.
- `tests/f32_parity/dot_product_f32.wj` and `dot_product_f64.wj` pin the dot product in the interpreter/compiled
  parity corpus: lengths 0, 3, 4, 5, 8 and 17 with mixed magnitudes, -0.0 products and NaNs, compared bit for bit.
  Restoring the multi-accumulator emission turns them red.
- The std float `sum()` does not yet meet rule 3, and the two engines disagree. For `[1e17, 1.0, -1e17]` in `f64`
  both print `0` where the correctly rounded sum is `1.0`. The empty `f64` sum prints `+0.0` interpreted and `-0.0`
  compiled. The `f32` sum of `[1e8, 1.0, -1e8]` prints `1.0` interpreted and `0` compiled. Making `sum()` correctly
  rounded in both engines is follow-up work. Until then a `sum()` reduction is not eligible for offload.
- Every later offload step ships with a parity gate: the corpus runs interpreted and compiled under every forced tier
  and must print identical bytes, and each guard has a mutant that turns its gate red.
- Forbidden: any codegen or runtime path that changes the order of float operations without a source opt-in.

## Decision needed from: project owner

Accept option A, accept option B, or keep compiled builds scalar (option C).
