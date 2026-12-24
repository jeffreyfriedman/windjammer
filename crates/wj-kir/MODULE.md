# crates/wj-kir

## Purpose
The kernel IR (version 2): the one device-code IR every GPU path lowers to and every backend prints from
(ADR-0051). Per-lane SSA with structured `if` and counted `loop`, memory in four spaces, barriers, subgroup
operations, atomics and fences with ordering and scope, matrix fragments and `mma`, conversions with named roundings,
fault-flag writes and a per-kernel precision profile.

## Inputs/Outputs
In: a `Kernel` built by a front end, or kernel text. Out: `validate` (ok, or the one `Rule` a kernel breaks),
`print` (canonical text) and `parse` (text to `Kernel`).

## Invariants
- `validate` trusts nothing and never panics; every check is `ensure(Rule::X, ...)`, one switch per rule.
- Values are numbered `%0, %1, ...` in text order and visible only in their region.
- The text form is canonical: `print(parse(t)) == t` for every text that parses; `parse(print(k)) == k` for every
  kernel that validates. Float constants are bit patterns, so signed zeros and NaN payloads round-trip.
- Every precision change is an explicit `convert`, with a rounding exactly when it can lose information.
- Narrow floats and block formats are type tags only; this crate does no arithmetic.

## Owns
The data model (`src/ir.rs`), scalar tags and the conversion table (`src/types.rs`), the rules
(`src/validate.rs`), the text form (`src/print.rs`, `src/parse.rs`, keywords in `src/names.rs`).

## Never decides
Lowering, scheduling or device capability; the reference evaluator; float arithmetic (the soft-float crate's job).

## Allowed imports
None: a leaf crate with no dependencies. Front ends and backends depend on it, never the reverse.

## Entry points
`wj_kir::validate`, `wj_kir::print`, `wj_kir::parse`, `wj_kir::ir::Kernel`.

## Tests
`cargo test --release -p wj-kir -- validate_ text_`. `tests/validate.rs`: per rule and per reason,
`tests/fixtures/rules/<rule>[.<case>].bad.kir` is rejected with that rule and the matching `.ok.kir` (the near miss)
validates. `tests/text.rs`: print, parse, print is the identity on every fixture. `scripts/verify-kir-mutations.sh`
(run in CI by `.github/workflows/kir.yml`) removes each rule and each reason in turn and makes the printer drop an
atomic's scope; each must turn its test red.
