# Architecture Decision Records

ADRs record decisions that shape the compiler, the language surface or the ecosystem, together with the
options considered. They exist so that agents and contributors stop re-deriving (or silently contradicting)
choices that the code and the docs currently leave implicit.

The table below is generated from each ADR's `Status` line, so it cannot drift. An ADR becomes `Accepted` only when the
owner edits its status and adds the date and any amendments; until then its recommendation is guidance, not policy.

<!-- wj:gen name=adr_index -->
| ADR | Title | Status |
|---|---|---|
| [0001](0001-ownership-truth.md) | Ownership truth: IR solver vs analyzer | Accepted |
| [0002](0002-local-mutability.md) | Local mutability: inferred vs explicit | Accepted |
| [0003](0003-owned-keyword.md) | The `owned` keyword | Proposed |
| [0004](0004-concurrency-surface.md) | Concurrency surface | Accepted |
| [0005](0005-error-strategy.md) | Error strategy: front-end checking vs rustc translation | Proposed |
| [0006](0006-optimizer-fate.md) | Optimizer fate | Accepted |
| [0007](0007-target-tiers-conformance.md) | Target tiers and conformance contract | Proposed |
| [0008](0008-stdlib-portability.md) | Stdlib portability | Proposed |
| [0009](0009-security-enforcement.md) | Security enforcement level | Proposed |
| [0010](0010-package-source-of-truth.md) | Package source of truth | Proposed |
| [0011](0011-release-version-policy.md) | Release and version policy across repos | Proposed |
| [0012](0012-rust-interop-boundary.md) | Rust interop boundary | Proposed |
| [0013](0013-bug-triage-tracker.md) | Bug-triage tracker | Proposed |
| [0014](0014-surface-syntax-rust-isms.md) | Windjammer-native surface syntax (retire leaked Rust-isms) | Accepted |
| [0015](0015-language-consistency-proposals.md) | Language consistency proposals (numerics, casts, paths, returns) | Accepted |
| [0016](0016-ownership-pins.md) | Pins: the surface for overriding inference | Proposed |
| [0017](0017-semantic-ir-for-all-backends.md) | One semantic layer, consumed by every backend | Accepted |
| [0018](0018-expressiveness-phase-2.md) | Expressiveness Phase 2 | Accepted |
| [0019](0019-process-model.md) | Lightweight processes, mailboxes and supervision (Elixir-inspired) | Proposed |
| [0020](0020-interpreter-execution-engine.md) | Interpreter execution engine (tree walker vs resolved/bytecode tier) | Accepted |
| [0021](0021-effects-and-capabilities.md) | Effects and capabilities | Accepted |
| [0022](0022-interpret-by-default.md) | `wj run` interprets by default; compiled is the release path | Accepted |
| [0023](0023-interpreter-rust-crate-bridge.md) | Interpreter host bridge for Rust code and Rust-crate dependencies | Proposed |
| [0024](0024-hot-reload.md) | `wj run --watch` and hot reload of function bodies | Proposed |
| [0025](0025-arenas.md) | Arenas as a user capability | Proposed |
| [0026](0026-rust-crate-dependencies.md) | First-class Rust crate dependencies (wj.toml, signature surfaces, effects) | Proposed |
| [0027](0027-typed-json-derive.md) | Typed JSON for structs and enums (one data model, two engines) | Proposed |
| [0028](0028-usize-class-in-the-numeric-solver.md) | An index class (`usize`) in the numeric solver | Accepted |
| [0029](0029-int-at-the-surface.md) | One type owner for widths; `usize` stays a language type | Proposed |
| [0030](0030-interpreter-rejects-what-rustc-rejects.md) | The interpreter refuses what the compiled build refuses, from the generated Rust | Proposed |
| [0031](0031-interpreter-crate-host.md) | The interpreter calls Rust crates through a cached crate host process | Proposed |
| [0032](0032-raw-sockets.md) | Raw TCP and UDP sockets in `std::net` | Proposed |
| [0033](0033-interpreted-first-cost.md) | Interpreted-first iteration without the final-build penalty | Proposed |
| [0034](0034-book-playground.md) | A live playground in the Windjammer Book, running in the reader's browser | Proposed |
| [0035](0035-time-travel-debugging.md) | Time-travel debugging from the effect journal | Proposed |
| [0036](0036-runtime-errors.md) | Runtime errors that explain themselves | Proposed |
| [0037](0037-agent-cost-levers.md) | Agent-cost levers, measured offline | Proposed |
| [0038](0038-interpreter-world-class.md) | A world-class interpreter, as a ladder of measured rungs | Proposed |
| [0039](0039-stdlib-one-way.md) | One correct way: the standard library surface | Proposed |
| [0040](0040-explicit-module-reexports.md) | A module re-exports a name only through an explicit `pub use` | Accepted |
| [0041](0041-printing-print-and-write.md) | Printing: `print` ends the line, `write` is exact | Accepted |
| [0042](0042-windjammer-owned-diagnostics.md) | Windjammer-owned diagnostics and run-time errors | Accepted |
| [0043](0043-trait-receiver-contract.md) | A trait's declared receiver is a contract; an implementation that changes `self` under `&self` is an error | Accepted |
| [0044](0044-sequences-return-lists-with-fusion.md) | Sequence methods return lists; `.lazy()` opts in; fusion ships with them | Accepted |
| [0049](0049-for-loop-writes-and-copies.md) | `for` loops: `in mut v` writes the elements, a changed copy is an error | Accepted |
| [0050](0050-contract-semantics.md) | Contract semantics: names, spec integers, loop decorators and the contracts level | Proposed |
| [0051](0051-call-site-ownership-ffi-and-alias-widths.md) | Call-site ownership, the extern boundary and `type` alias widths | Proposed |
<!-- wj:end -->

## Template

Copy this into `NNNN-short-title.md` (next free number, four digits).

```markdown
# ADR-NNNN: Title

- **Status:** Proposed | Accepted (YYYY-MM-DD) | Superseded by ADR-XXXX | Rejected
- **Date:** YYYY-MM-DD
- **Related:** RFCs, code paths, other ADRs

## Context
What is true today (with file paths as evidence) and why a decision is needed.

## Options
### A. ...
### B. ...
(Pros, cons, cost, what each breaks.)

## Recommendation
One option, and the reasons.

## Consequences
What changes in code, docs, tests and user programs if adopted; what becomes forbidden.

## Decision needed from: project owner
The specific question(s) to answer.
```
