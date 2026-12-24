---
status: accepted
last_verified: 546cdf9d0
---
# ADR-0051: Kernel IR v2: one device IR for every GPU path

- **Status:** Accepted (Owner decision, 2026-12-14)
- **Date:** 2026-12-14
- **Related:** [ADR-0017](0017-semantic-ir-for-all-backends.md) (the semantic layer this IR sits below),
  `crates/wj-kir/`, `crates/wj-gpu-worker/` (kernel IR v1), `src/codegen/wgsl/` (the WGSL body printer),
  `docs/spec/numeric.md`

## Context
Device code reaches a GPU along four paths today: the GPU offload worker, `@kernel` functions, WJSL shaders and
`--target wgsl`. Each lowers to its device form on its own. The offload worker has a small kernel IR (v1) with its own
validator; the WGSL backend prints function bodies straight from the program tree. Four lowerings means four places
that decide what a narrowing conversion rounds to, which memory an atomic may touch, or whether a barrier can be
reached by only some lanes of a group, and four places where a fix has to land.

The next generation of kernels needs more than v1 can say: group memory and barriers, subgroup operations, atomics
with an ordering and a scope, matrix fragments and `mma`, low-precision and block-scaled formats (`f8`, `q4<32>`,
MX and NV formats), `f64`, and an explicit numeric contract per kernel.

## Options
1. **Grow v1 inside the worker.** Least work now, but v1 lives in the worker crate, so `@kernel`, WJSL and the WGSL
   target would keep their own lowerings.
2. **One IR per path, sharing a validator.** Shares the rules, not the representation; every printer still has to be
   written four times.
3. **One device IR, in its own leaf crate, for every path (chosen).** Every GPU path lowers to it; one validator
   decides legality; one printer per device language reads it.

## Decision
**Kernel IR v2 is the only device IR** for the offload worker, `@kernel`, WJSL and `--target wgsl` (Owner decision,
2026-12-14). That is the target: those four paths are to lower to it, and they migrate to it in later steps. The first
step is the core alone: the data model, the validator and the text form, in the leaf crate `wj-kir`, which depends on
nothing else in the workspace, so the compiler, the interpreter and the worker can all use it. No path lowers to it
yet.

It is device code, not a second semantic layer: the semantic layer of ADR-0017 decides what a program means, and a
kernel in this IR is what that meaning becomes on a device. Nothing in it re-decides ownership, mutability or numeric
widths; it records the result.

### Shape
- **Per-lane SSA.** Every value (`%n`, numbered in text order) is defined once and holds one value per lane. Control
  flow is structured only: an `if` with two regions and a counted `loop` with loop-carried values. Both yield their
  results. There is no goto and no unstructured exit, so uniformity and barrier legality are decidable by walking the
  tree.
- **Memory spaces:** `device`, `group` (shared by the lanes of one group), `lane` (private) and `constant`
  (read-only). Each binding has an element type, a length and an access (`read` or `read_write`).
- **Synchronization:** `barrier` with a scope; atomics (`atomic`, `atomic_cas`, `atomic_load`, `atomic_store`) and
  `fence`, each with an explicit ordering (`relaxed`, `acquire`, `release`, `acq_rel`, `seq_cst`) and scope
  (`subgroup`, `group`, `device`). Nothing is implicit: a printer never has to guess a memory model.
- **Subgroups:** reductions (`sum`, `min`, `max`, `prefix_sum`), `ballot`, `broadcast` and `shuffle_xor`.
- **Fragments:** `frag<role,elem,RxC>` values for the A, B and accumulator operands of a matrix multiply, loaded,
  filled, multiplied (`mma`) and stored cooperatively.
- **Conversions name their rounding.** A conversion that can lose information must say how (`nearest_even`,
  `toward_zero`, `stochastic` with a random operand, or `wrap` between integers); an exact one must not.
- **Faults.** `fault CODE %cond` records an error code instead of reading or writing out of bounds, so a device
  failure is reported, never silent. Placing the guard is the job of the lowering that builds the kernel: `validate`
  checks constant indices against their binding, but it does not require a `fault` before an access at a computed
  index.
- **Types.** Every scalar is a tag: `bool`, 8/32/64-bit signed and unsigned integers, `f16`, `bf16`, `f32`, `f64`,
  `f8e4m3`, `f8e5m2`, `i4`, `u4` and the block formats `q4<B>`, `nf4<B>`, `q8<B>`, `mxf8<32>`, `mxf6<32>`, `mxf4<32>`,
  `nvf4<16>`. The `f8` formats, `i4`, `u4` and the block formats are storage-only: they are loaded, converted and
  stored, never computed on. Whether a device supports a type (`f64` is the usual case) is a capability question for the
  printer and the runtime, not a validity question for the IR.
- **Numeric profile per kernel:** `exact` (IEEE per operation, no contraction, a fixed reduction order),
  `int-exact` (integer matrix units with an exact float epilogue), `fma_ok` (contraction allowed where the source
  marks it; float `mma` only with an `f32` accumulator), `mma_f16acc<chunk>` (split `f16` accumulation: `chunk`
  elements of K in the narrow accumulator, then into `f32`) and `fast` (contraction, reassociation and approximate
  transcendentals). The profile says what a backend may do to the arithmetic. Float `mma` is invalid under `exact`
  and `int-exact`, and so are float subgroup reductions (Owner decision, 2026-12-24: their order is not fixed, so they
  belong only to kernels with a tolerance). Integer subgroup reductions are exact and allowed under every profile.

### Validation
`validate` takes untrusted input and never panics. Each rejection names one rule (`operand-type`, `scope`,
`barrier-divergent`, ...) and the statement it was found at. Every rule has a malformed fixture that breaks it and an
accepted near miss; a rule with several distinct reasons has one fixture pair per reason. CI runs a mutation check
(`scripts/verify-kir-mutations.sh`) that removes each rule, and each reason, in turn, to prove its fixture fails
without it.

Cooperative operations need uniform control flow: a `barrier` (`barrier-divergent`), every subgroup operation
(`subgroup-divergent`) and every fragment load, fill, store and `mma` (`fragment-divergent`) is valid only where every
enclosing `if` condition and loop bound is uniform across the group. Uniform values are constants, parameters,
group-level builtins, loads from constant memory at a uniform index, and values computed only from those; an `if`
result is uniform when its condition and both yielded values are. The analysis is conservative: loop-carried values
and loop results are treated as non-uniform, and uniform across the group is asked even where the subgroup would do.

### Text form
The IR has one canonical text form. `print` and `parse` round-trip exactly: `print(parse(t)) == t` for every text
`parse` accepts, and `parse(print(k)) == k` for every valid kernel. The tests check the first on every fixture and on
every edited copy of a fixture (a line dropped, an operand renumbered) that still parses. The parser accepts canonical
text only (exact indentation, single spaces, no comments, decimal integers without leading zeros). Float constants are
written as their bit pattern in hex (`const f32 0x80000000`), so signed zero, NaN payloads and subnormals survive the
trip.

### Consequences
- Kernel IR v1 in the offload worker and the WGSL body printer in `src/codegen/wgsl/` are retired once their paths
  lower to this IR; the single WGSL printer moves next to the IR.
- A new device target is one printer over a validated kernel, not a new lowering from the program tree.
- The validator's rules are the legality contract every printer may rely on, so a printer never re-checks them.
