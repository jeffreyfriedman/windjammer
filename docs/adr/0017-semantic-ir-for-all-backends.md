---
status: accepted
last_verified: 3590f15f02b0
---
# ADR-0017: One semantic layer, consumed by every backend

- **Status:** Accepted (2026-12-23)
- **Date:** 2026-10-11; accepted 2026-12-23
- **Related:** [ADR-0001](0001-ownership-truth.md), [ADR-0002](0002-local-mutability.md), [ADR-0007](0007-target-tiers-conformance.md), [ADR-0015](0015-language-consistency-proposals.md), [ADR-0016](0016-ownership-pins.md), [ADR-0030](0030-interpreter-rejects-what-rustc-rejects.md), `docs/spec/inference.md`, `docs/spec/convergence-plan.md`, `src/ir/`, `src/codegen/portable/`

## Context
ADR-0001 makes the IR solver the only writer of ownership decisions. The convergence plan (C0-C7) executes that
for the Rust backend. Two observations widen the scope:

1. The facts the solver needs to decide Rust ownership well (who mutates a value, whether a value escapes or is
   aliased, where a variable is used for the last time, which numeric width a value has) are not Rust facts. They are
   properties of the Windjammer program.
2. The Go and JS/TS emitters (`src/codegen/portable`) re-derive a subset of the same facts on their own: parameter
   modes come from the analyzer registry, every owned use of an aggregate place is wrapped in a defensive `PK::Copy`,
   and integer widths are inferred by the portable lowering. When the Rust path gets smarter, they do not.

Today one parameter's mode is decided in four places (D-OWNERS-OWN) and the clone decision of the solver is never
read (D-CLONE-OWNERS). Fixing that for Rust only would leave the same duplication between Rust and the portable layer.

## Decision
A single, target-independent **semantic layer** (the IR solver plus the fact passes it reads) produces a typed
**semantic facts** interface. Every backend (Rust, Go, JavaScript/TypeScript, and any future output language)
consumes it; no backend re-decides a fact the interface carries. The interpreter is the reference for all of them
(see Conformance).

### The facts record meaning, not a target's spelling
A fact states what the program means. For every value the facts record:

- its **type**;
- its **exact numeric width**;
- whether it is **shared** (read, not changed, by the receiver of the value), **changed** (changed in place, and the
  change is visible to the owner), **moved** (ownership passes to the receiver; the source is not used again) or
  **copied** (the receiver observes an independent value).

No target form appears in a fact. `&`, `&mut`, `&str`, `String`, `.clone()`, `as f32`, pointers, cells and `BigInt`
are one backend's realization of a fact (see Realization), never the fact itself.

### The facts (the backend contract)
Keyed by stable identity (function `DefId` / parameter index / binding id / expression node id; the current
(line, column) keys are a transition state, see convergence plan C2/C3), never by bare names:

| Fact | Meaning | Producer |
|---|---|---|
| `param_mode(fn, i)` | how the callee receives argument `i`: shared, changed or moved (solver names `Ref` / `MutRef` / `Owned`; OWN-* rules, pins as lower bounds) | IR solver |
| `receiver_mode(fn)` | the same for the receiver `self` (SELF-* rules) | IR solver |
| `mutated(binding)` | the binding (or a path rooted at it) is written | fact pass |
| `escapes(binding)` | the value is stored, returned or captured by an escaping closure | fact pass |
| `lent_mut(binding)` | the binding is passed as an argument or receiver whose mode is changed: the callee changes the binding's value in place and the caller observes the change after the call | IR solver (call-site formals) |
| `consumed(binding, site)` | the use moves the value: it is passed as a moved argument or receiver (including generic trait methods such as `Into::into`) | IR solver |
| `last_use(binding, site)` | no later read of the binding on any path after `site` | liveness pass |
| `needs_copy(site)` | the use at `site` must observe an independent value (CLONE-* rules) | IR solver |
| `width(expr)` | the exact numeric type of the value (ADR-0015 defaults: `int` is a signed 64-bit integer, `float` a 64-bit float; explicit widths exact) | numeric solver |
| `conversions(expr)` | checked numeric conversions the solver placed (ADR-0015 #2) | numeric solver |

Invariant (money-type correctness): no backend inserts a narrowing numeric conversion that is not in `conversions`.
If a backend would need one, the semantic layer reports a diagnostic (NUM-MIXED) instead; silent truncation of an
`int` is never an acceptable realization.

Requests for new facts from a backend stream (for example the portable-gaps stream asking for `lent_mut`) are
added to this table for every backend and produced by the semantic layer, with a spec rule and a test; the backend
does not derive them locally.

### Realization (one backend's spelling of a fact)
Each backend translates facts into its own language. The spellings below are examples of realizations, not part of
the contract:

| Fact | Rust | Go | JavaScript / TypeScript |
|---|---|---|---|
| shared (a use that is not moved, changed or copied) | `&T`, `&str` | a value or a pointer, as the facts allow | a reference that is not written |
| changed (`mutated`, `lent_mut`) | `&mut T` | a pointer | a cell for scalars, the object for aggregates |
| moved | the owned value | the value | the value |
| copied (`needs_copy`) | `.clone()` | an explicit copy | an explicit copy |
| `width` | the exact Rust integer or float type | the exact Go type | `number` when `width` proves the range, else `BigInt` |

### What each backend may and must do
* **Must** read every decision it emits from the facts: Rust prints `&`/`&mut`/owned and `.clone()` exactly where the
  facts say; Go/JS/TS print a copy exactly where `needs_copy` holds.
* **May** use a fact to omit work that is unobservable under value semantics: `const`/`Object.freeze`/read-only views when `!mutated`,
  native numbers instead of `BigInt` when `width` proves the range, skipping a bounds check when an index is proven
  in range.
* **Must** realize each fact with the same observable behavior, derived only from facts; otherwise the compiler
  refuses the program for that target with a clear diagnostic that names the fact and the target. For example, a
  64-bit integer whose range `width` does not bound, on a target without exact 64-bit integers, is a refusal. A
  backend never guesses. A "conservative copy" when a fact is missing is a backend decision, so it is not allowed
  either: copies are printed where `needs_copy` holds and nowhere else (the solver accounts for `last_use` and
  `escapes` when it decides `needs_copy`).
* **Must not** contradict a fact or add a decision path of its own (no `promote_*` / `demote_*` passes, no
  string-level `.clone()` surgery, no width heuristics). A missing fact is added to the semantic layer for every
  backend, with a spec rule and a test.

### Conformance
`tests/backend_conformance_test.rs` and the convergence gates (`tests/convergence_gates_test.rs`) are the contract:
for every conformance program, every backend's output equals the interpreter's (the reference), and the facts
each backend consumed are the same object. A backend is supported for the programs and std surface that pass on it;
the rest is listed as unsupported for that target ([ADR-0007](0007-target-tiers-conformance.md)). A backend
optimization that relies on a fact must have a conformance program where the fact is false (so the path where the fact does not
hold is exercised too).

## Binding for every supported target
Improvements made in the semantic layer reach every supported target: alias and escape facts let the solver place fewer copies
(`needs_copy`), immutability gives `const`/frozen values, last use gives a move instead of a copy, and width facts give correct
overflow behavior and `BigInt` choices. This binds every target for the programs it supports; a target that cannot
realize a fact with the same observable behavior from the facts alone refuses (see above) rather than falling back to its own decision.

## Sequencing
After convergence-plan C5/C6 (the solver is the single owner for Rust). First portable consumers: `needs_copy` /
`last_use` (copies), `mutated` (immutability), `width` (integer representation). Go and JavaScript move onto the
facts after the Rust backend reads its number, text and copy decisions from them; Go first, then JavaScript. Each
change ships with conformance programs that prove no behavior change and a measurement (copies emitted over the
conformance corpus).

## Status of the implementation (2026-10-12)
* `last_use` exists (`src/ir/liveness.rs`, keyed by AST node identity) and is stored on `IrFunction::last_uses`.
  The portable lowering consumes it: a `let`-bound or by-value local is moved, not copied, at its last use
  (`src/codegen/portable/lower/mod.rs::own`). Measured by `tests/semantic_facts_portable_test.rs`
  (ratchet `tests/golden/portable_copies.txt`); behavior checked by the backend conformance suite.
* `width` for unconstrained integer literals exists (`src/ir/numeric_defaults.rs`, NUM-DEFAULT-INT) and the Rust
  backend consumes it; the IR solver's integer default is `int` (i64).
* Not yet: `param_mode`/`receiver_mode` from the solver (the portable layer still reads the analyzer registry until
  convergence-plan C5), `mutated`, `escapes`, `lent_mut`, `consumed`, `needs_copy` per site (C6).

## Implementation acceptance
The contract is accepted; the implementation is accepted when the interpreter, like every backend, reads the facts
and decides nothing itself. The criteria and the ranked list of facts the interpreter still derives on its own are
in [semantic facts in the interpreter](../design/semantic-facts-interpreter-gaps.md).
[ADR-0051](0051-call-site-ownership-ffi-and-alias-widths.md) decides how a call site realizes `param_mode`,
`consumed` and `last_use`, the extern boundary, and `type` aliases for `width`.

## Consequences
* `src/codegen/portable/env.rs` stops reading parameter modes from the analyzer registry and reads the facts.
* The analyzer becomes fact collection only (ADR-0001 option A); fitness tests forbid decision writers outside `src/ir`.
* The facts interface is versioned with the IR; changing a fact's meaning is an ADR-level change.

## Decision record
The project owner accepted the contract on 2026-12-23 for every backend, not only Rust: the facts plus the
may/must/must-not rules. With the acceptance the facts are stated in target-neutral terms (`lent_mut` is no longer
defined by `&mut`), the "same observable behavior" realization rule is narrowed to the same observable
behavior derived only from facts, or refusal (no conservative copy when a fact is missing), and the former "Aim, not promise" section binds every supported target.
