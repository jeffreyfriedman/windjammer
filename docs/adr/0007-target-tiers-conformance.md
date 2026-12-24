---
status: proposed
last_verified: b623f253a610
---
# ADR-0007: Target tiers and conformance contract

- **Status:** Proposed
- **Date:** 2026-10-10
- **Related:** [design/multi-target-codegen.md](../design/multi-target-codegen.md), [EXPORT_TARGETS.md](../EXPORT_TARGETS.md), `tests/conformance/README.md`, `src/codegen/{rust,go,javascript,wasm.rs,wgsl}`, `src/interpreter/`

## Context
`wj build --target` accepts `rust` (default), `javascript`, `wasm` (`src/bin/wj_cli_args.rs`); the legacy `windjammer`
binary also lists `go`, `node`, `python`, `c` (the last three marked "future"). Backends differ widely in maturity:
- Rust: production; consumes the IR solver.
- Go and JavaScript: call `prepare_ir_context` and discard the result (`let _ir = ...`), so they do their own
  ownership-free translation. Go is labeled "experimental" in the CLI.
- WASM: goes through the Rust generator (`src/codegen/wasm.rs`, component generator).
- WGSL: a separate shader path (WJSL), with three overlapping shader stacks noted in the plan.
- Interpreter (`src/interpreter/`, `wj repl`): exists, undocumented as a target.
`tests/conformance/` holds a small set of `.wj` programs with expected stdout and a runner script that today compiles only to Rust;
its README says every backend must give identical output, but nothing enforces that.

## Options
### A. Explicit tiers gated by conformance
- Tier 1 (Rust): full language, every release gate.
- Tier 2 (WASM, JS): conformance suite must pass for the documented subset; failures block promotion, listed in a per-target skip file.
- Tier 3 (Go, WGSL): experimental; no stability promise; may be removed.
- The interpreter is outside the tiers: it is the conformance reference (see the amendment "interpreter as the conformance reference").
A target is promoted when it consumes the IR (ADR-0001) and passes the suite.
### B. All backends equal
Pros: simple message. Cons: untrue today; multiplies cost of every language change.
### C. Rust only; remove Go/JS/WASM
Pros: focus. Cons: discards WASM/web value and existing work; contradicts the multi-target pitch.

## Recommendation
Option A. Make `tests/conformance` multi-target (one expected-output file, N runners), add a per-target subset manifest, and
require new language features to ship with conformance cases before any backend claims support. Documentation states the tier of
each target.

## Consequences
- README lists tiers (done in this change, with "unverified" for non-Rust targets).
- CLI help marks Tier 3 targets experimental; unsupported target names (`node`, `python`, `c`) are removed or error clearly.
- Backend trait over `IrModule` (plan WP 11) is the promotion mechanism.

## Decision needed from: project owner
Approve the tier assignment (especially JS and Go) and the rule that conformance gates promotion.

## Amendment: interpreter tier (applied)
*Interpreter tier.* The interpreter (`wj run --interpret`, `wj test --interpret`, `wj repl`) is a Tier-2 development
target with a narrower contract than the compiled targets: it implements the language subset listed in
`docs/INTERPRETER.md` with Rust-identical stdout, panic behavior and exit codes (debug-build integer semantics), and reports any
other construct as `unsupported in the interpreter` (exit 2). It is gated by `tests/interpreter_differential_test.rs`
(independent Python oracles plus compiled Rust) and `tests/interpreter_semantics_test.rs`; a regression in either blocks a
release. It is not a release path; `wj build` remains the production route. (This supersedes the "Tier 3" placement of the
interpreter in Option A above. Its oracle tests stay; the amendment "interpreter as the conformance reference" below
adds the reference role.)

## Amendment: conformance on every backend, measured (applied)
The tier of a target is now a generated fact, not an assignment: `scripts/wj/target_tiers.wj run` builds and runs `tests/conformance` and the spec's `run`/`panic` cases (`tests/spec`) through rust, javascript, typescript, go and the interpreter (wasm: the Rust backend's output built for `wasm32-wasip1` and run under wasmtime, which the PC has; `-t wasm` itself emits a browser library with no headless runner; where wasmtime is missing the row reads "not run"), records one row per (backend, suite, program) in `tests/conformance/backend_results.tsv`, and writes [docs/TARGET_TIERS.md](../TARGET_TIERS.md). **Tier 1** is every program passing on that backend; **Tier 2** is experimental and the exact failing list is published. Each failure is in `tests/conformance/backend_ledger.tsv` with a reason; the ledger may only shrink (`backend_ratchet.tsv`: a larger ledger fails, and a smaller one fails until the ratchet is lowered). `target_tiers.wj check` is the toolchain-free gate (stale table, unlisted failure, stale ledger entry, new program without a row). A backend whose toolchain is missing is recorded `not-run` with the missing tool, never as a pass; the machine that has it re-runs `target_tiers.wj run <wj> --backend <name>` and commits the result. This supersedes the assignment of Rust/WASM/JS/Go to fixed tiers above; the interpreter amendment stands, and the reference amendment below adds the interpreter's reference role.

## Amendment: interpreter as the conformance reference (2026-12-23)
The interpreter is the reference implementation of the language and sits outside the tiers. Only the reference role is
new. The interpreter-tier amendment above already made the interpreter a development target with its own contract,
and the measured-tiers amendment above already measures it per target; both stand, and the reference role only takes
the interpreter out of the tier ranking. What changes is the expected output: every
output language (Rust, Go, JavaScript/TypeScript, WASM and any future one) is measured against the interpreter's
output, so a target conforms on a program when its output equals the interpreter's on that program. A target is
supported for the programs and std surface that pass on it; the rest is listed as unsupported for that target (the
ledger of the measured-tiers amendment). The independent oracle tests of the interpreter-tier amendment
(`tests/interpreter_differential_test.rs`, `tests/interpreter_semantics_test.rs`) stay the check on the interpreter
itself, and a regression in either still blocks a release. This follows the project owner's 2026-12-23 decision that
every output language goes through the one semantic layer of [ADR-0017](0017-semantic-ir-for-all-backends.md), with
the interpreter as the reference.
