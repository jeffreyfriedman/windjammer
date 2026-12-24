# src/ir/

## Purpose
Safety-typed intermediate representation between analyzer and codegen: `IrModule`/`IrNode` with `SafetyType` (ownership, effects, taint, execution mode), plus the unified constraint solver and the numeric solver.

## Inputs/Outputs
In: analyzed program (`analyzer`) and `parser` AST. Out: `IrModule` with solved ownership/effect/taint/execution data and `IrDiagnostic`s.

## Invariants
- Every compilation runs the pipeline; solvers must be deterministic and idempotent.
- The IR is meant to be the single owner of ownership/clone/numeric decisions (`solver.rs`; the unused `numeric_solver.rs` was deleted in C4, widths now flow through the unified solver and the legacy collectors until WP 8 finishes), but legacy analyzer/codegen paths still decide too.
- The stdlib tables (effect declarations, taint sources/sinks) depend on the stdlib registry only: a session computes them once (`stdlib_tables::StdlibTables`) and passes them to its pipelines (`IrPipeline::with_stdlib_tables`); no process-global memo. Gate: tests/stdlib_tables_test.rs.
- `ir` must not depend on `codegen`; the current imports are tracked debt (WP 4: neutral `ir_contract`).

## Owns
IR node types, lowering (`lower.rs`), constraints/solver, effects, taint, capability profiles/lock, execution mode, numeric bridge/solver, coercion encoding. Core-type method calls (`Vec`, `HashMap`, `Option`, `Result`, `String`, `f32`/`f64`, ...) are typed from `typing::core_surface` (`std/rust_core.wji`, option C stage C1) by `constraint_gen/structure.rs` (`emit_core_surface_constraints`, stage C2): the receiver, arguments and result are bound to the declared signature structurally (`HasPart`: elements, tuple fields, payloads, closure parameters and results), so a declared width reaches every literal and binding of its class; `usize` slots are index uses or sources, other numeric types exact. Sequences also have the enumerable methods of `std/enumerable.wj`; `Vec::new()` and other associated functions are typed the same way. A value used where the walk cannot read the expected type (a call with no signature, a generic or named formal) is opaque: its class and the parts of that class stay with the legacy deciders, every other class is published, including at the `int` / `float` default. Static types (`constraint_gen/numeric.rs` `static_type`) come from declarations only: parameters, annotated and surface-typed locals, loop elements of a declared sequence, `Some(x)` / `Ok(x)` / `Err(e)` bindings of a declared `Option` / `Result`, struct fields, `Vec` elements, a user method's or operator impl's declared result (`(a + b) * 0.5`); a method on a value of a user type resolves against that type's signature. `assert_eq` / `assert_ne` (intrinsics) relate their two operands like `==`. `constraint_gen/value_types.rs` finds the declared type of a value reached another way (a box, a generic field, a closure's result, a tuple part, a constant of another module, an `if` value) and records the operands that meet at two declared widths (NUM-MIXED-WIDTH); a value whose width nothing settles is NUM-UNSETTLED, and the backend refuses a build that would cut it. `constraint_gen/opaque_receiver.rs` (OWN-OPAQUE-RECEIVER, docs/spec/inference.md): a by-value parameter of an undeclared nominal type that receives a method call with no signature stays owned.

## Semantic facts (ADR-0017)
`liveness.rs` (`last_uses` / `last_moves`, `dying_in`, `read_after`, `captures`, by AST node identity; the Rust backend's reuse clones and closure capture mode obey them, C6 MOVE-LAST-USE / CLONE-USE-AFTER-MOVE / CLOS-MOVE-CAPTURE) and `numeric_facts.rs` (ADR-0028: publishes the solver's widths as NUM-LITERAL-WIDTH, NUM-LOCAL-WIDTH, NUM-USIZE index-source widths and NUM-USIZE-TO-INT conversions; classes needing an index-use conversion or naming a shadowed local are held for the legacy path; a local bound to a borrow (`&x`, `opt.unwrap_or(&d)`) gets no NUM-LOCAL-WIDTH, since it holds a reference) are target-independent facts stored on `IrFunction`; backends consume them and never re-decide. `numeric_defaults.rs` only keeps the node and literal identities these facts are keyed by (its NUM-DEFAULT-INT pre-pass is deleted: the solver publishes the default).

Local types (`local_types.rs`): `IrFunction::local_types` by name for a name whose bindings agree, and
`use_local_types` per read (identifier position) for a name bound several times with different types, so a later
`let t: int` does not retype an earlier loop variable `t`.
Only `for p in mut v` (ADR-0049) iterates a collection mutably; no loop write-through is inferred.

## Effect facts (ADR-0021)
`effect_facts/`: the capability model (`model` = `crates/windjammer-runtime/src/caps_core`, ONE source compiled into both the compiler and the runtime: vocabulary, path/host/name matching, grants), THE sink table (`sinks`; the interpreter gate reads it, nothing else classifies effects), `wj.toml` parsing (`manifest`), per-package grants and the lock file (`packages`, `lock`), the pass over `resolve` output (`analysis`: per-function effect sets with provenance, latent parameters, open calls), `[policy]` (`policy`), findings (`violations`), what a compiled program needs (`install`: proven vs run-time guard) and the `wj explain-effects` views (`report`), `durable fn` rules WJ0045-WJ0048 and step sites (`durable`). Tests: unit tests inline; `tests/effects_{escape,soundness,packages,compiled,vectors,runtime_audit}_test.rs`, `tests/spec/effects/`.

## Reporting
`explain/` (`wj explain-ownership`) only reports: it re-reads the constraint set (with provenance rule IDs, `ConstraintOrigin`), the IR result and the emitted Rust, and shows where analyzer / solver / IR / codegen disagree. It never feeds a decision back. Rule IDs: `explain/rules.rs` <-> `docs/spec/inference.md`.

## Never decides
Text emission for a target, parsing, file IO.

## Allowed imports
Layer `ir`. May import: every module in a lower layer (support < syntax < resolve < types < ownership). Known violations (tracked in docs/architecture-allowlist.toml, may only shrink): `codegen`, `compiler`.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

## Entry points
`IrPipeline::new`/`with_config`, `lower_to_ir`, `lower_multi_file_to_ir` (src/ir/pipeline.rs); `IrNode` types in node.rs.

## Tests
tests/ir_*_test.rs (call-site coercion, cutover) and inline solver tests.
Run: `cargo test --release --test all <filter>`; architecture rules: `cargo test --release --test all architecture`.
