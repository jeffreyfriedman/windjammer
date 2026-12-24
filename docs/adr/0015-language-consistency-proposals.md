---
status: accepted
last_verified: 3406ef05bb35
---
# ADR-0015: Language consistency proposals (numerics, casts, paths, returns)

- **Status:** Accepted (2026-10-11): 1, 2, 3, 5. Removed: 4 (`::` to `.`; revisit only if needed). 6 advisory.
- **Date:** 2026-10-11
- **Related:** [ADR-0014](0014-surface-syntax-rust-isms.md), [ADR-0002](0002-local-mutability.md), [ADR-0012](0012-rust-interop-boundary.md), `docs/ARCHITECTURE_IMPROVEMENT_PLAN.md` (WP6-8)

## Context
Most recent compiler fix commits are integer-width and clone corrections; Rust conventions that Windjammer
inherits (width zoo, truncating `as`, `::` paths) push complexity into inference. This ADR lists candidate
simplifications, each independent.

## 1. One default numeric type (Accepted)
`int` = 64-bit, overflow-checked; `float` = f64. Indexing and `len()` accept `int` via a checked conversion.
Explicit widths (`u8`, `i32`, `usize`) only at FFI/binary-layout/perf boundaries.
- Pros: removes the usize/i32 cast churn and most of numeric-solver complexity (WP8); same semantics on Rust/Go/JS (JS needs BigInt or checked 53-bit policy — see ADR-0007).
- Cons: 64-bit everywhere costs memory in large arrays; behavior change for existing sources.
- Control is preserved: explicit widths (`u8`, `i32`, `u32`, `usize`, `f32`) remain first-class types and are never silently widened or narrowed; annotations and literal suffixes win over the default; mixed-width arithmetic requires explicit conversion (#2). Only *unannotated* values default to `int`/`float`. GPU/FFI/binary layouts keep their declared widths.

## 2. Checked conversions instead of `as` (Accepted)
`int(x)`, `float(x)` convert losslessly or fail/panic when out of range; `x.truncate()`/`x.wrapping()` are explicit.
Pros: no silent truncation. Cons: migration via `wj fix`.

## 3. `to_string(self)` auto-provides Display/interpolation (Accepted)
Defining `fn to_string(self) -> string` makes the type printable/interpolatable (like derives). Removes `impl Display` boilerplate.

## 4. Implicit final expression stays (Accepted)
No forced `return`: `if`/`match`/closures/pipes are expressions. Add diagnostics: declared return type with a
non-value last statement or a non-returning path is an error with a span; lint against `return x` as the final
statement. `return` remains for early exit.

## 5a. `if x is Pattern` (advisory, specified here, not implemented)
Status: **advisory**, so the parser does not accept it yet; this section is the spec an implementation
must follow (decided with the parser-gaps work, 2026-10-11).

* Syntax: `expr is Pattern` is a boolean expression of precedence just above `&&`/`||` and below
  comparison. `if x is Some(v) { use(v) }` is exactly `if let Some(v) = x { use(v) }`; the bindings
  of `Pattern` are in scope in the `then` block and in the remainder of a `&&` chain:
  `if x is Some(v) && v > 3 { .. }`. Bindings never escape an `||` chain or a negation.
* `x is Pattern` outside a condition is a plain `bool` (`let ok = x is Ok(_)`); patterns that bind
  there are an error ("binding in `is` needs an `if`/`while`/`&&` context"), with the fix suggestion
  to use `matches`.
* `x is not Pattern` is the negation and binds nothing. `!(x is P)` is accepted, `not` is the preferred form.
* Lowering: parser desugars to the same AST as `if let`/`matches`, so every backend sees one node.
  Rust: `if let`/`matches!`; Go/JS: the existing pattern-test lowering.
* Why advisory: `if let` already works and `is` adds a second spelling; adopt only if usage data
  from agent-written programs shows `if let` is a frequent error source. Kill criterion: if after
  implementing, `is` programs do not parse first-try more often than `if let` programs in the
  conformance generator, remove it.

## 5. Lower priority (advisory)
`if x is Some(v)` for `if let`; documented string byte-vs-char indexing rule; no `unsafe` in `.wj` (use `rust { }`, ADR-0012).

## Implementation
Sequenced behind the DefId resolver and single numeric solver (WP6-8): #4 and #3 and #2 first (independent), #1 with the solver, each with `wj fix` migrations.

## Implementation status (idiom-gaps)
- #1: unannotated `float` literals now emit `f64` in the Rust backend (was `f32`); a cast operand keeps its own width. The `int` default is still `i32` inside the numeric solver (`type_inference/int_inference`, `Unknown -> I32` plus the "prefer non-default" rule); flipping it needs a weak-default marker and is the largest remaining source of `// rust: gap` programs (E0308 width mismatches).
  - Amendment (2026-12-22, t-fffb27): the unified solver has defaulted unconstrained integer classes to `i64` since 01a5d76ce (2026-10-18, `resolve_numeric_classes` in `src/ir/solver.rs`); `let big = 3000000000` emits `3000000000_i64`, and `2000000000 + 2000000000` prints 4000000000 compiled and interpreted. The `i32` default described above is the legacy `type_inference/int_inference` fallback only, which the backend still uses for integer classes that `ir::numeric_facts` withholds. Known open shapes: a `let` in a trait default method body, and a closure local added to a typed closure parameter (`docs/spec/inference-divergences.md`, D-NUM-DEFAULT). Both wait on the weak-default marker design item.
- #4: W0009 (trailing `return`, fixed by `wj fix`) and W0011 (declared return type, body ends without a value) are lints; `wj check` surfaces them through `RustLeakageLinter`.
