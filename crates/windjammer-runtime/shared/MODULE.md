# crates/windjammer-runtime/shared (package `windjammer-shared`)

## Purpose
The one implementation of what the interpreter, `wj check` and compiled programs must do alike: the capability model, raw sockets, the `durable fn` journal and file operations that differ per OS.

## Inputs/Outputs
In: calls from `windjammer` (the compiler and its interpreter) and `windjammer-runtime` (compiled programs). Out: capability decisions, socket and journal operations.

## Invariants
- One copy of each module. Both crates depend on this one; neither has a module of the same name nor reads these files with `#[path]` (gate: `scripts/wj/std_onebody_gate.wj`).
- Only `std`, and `libc` on unix. `durable_core` also needs `serde_json` and sits behind the feature `durable`, so a program that uses neither gets no third-party crate but libc.
- The crate lives inside the directory of `windjammer-runtime`, so every copy of that directory (the one `wj` embeds and writes to its cache, the one `wj test` makes) is a complete runtime with a relative path that still resolves.
- It is published, because both dependents are. Its API is internal and changes in any release.

## Owns
`caps_core` (ADR-0021), `net_core` (ADR-0032), `durable_core` (ADR-0021 E4b), `platform_core` (docs/design/platform-boundary.md).

## Never decides
Where a capability is checked, what a program is granted, or how values look in the interpreter or in Rust: the dependents wrap these modules.

## Allowed imports
`std`, `libc`, `serde_json`. Never `windjammer` or `windjammer-runtime`.

## Entry points
`src/lib.rs` declares the four modules. Dependents see them as `windjammer_runtime::{caps_core, net_core, durable_core}`, `windjammer::ir::effect_facts::model`, `windjammer::interpreter::{durable_core, net_core}` and `windjammer::platform::sync_path`.

## Tests
`cargo test -p windjammer-shared --all-features` (inline tests); the vectors in `tests/effects/` run against both dependents.
