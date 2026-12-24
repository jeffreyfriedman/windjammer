# src/stdlib_surface/

## Purpose
Declarative tables of the built-in standard-library surface (ADR-0018). Today: the methods of a `json::Value` (`json_receivers.rs`: `wj check` WJ0015 and the interpreter's registrations, held together by a test), the known-method name table (`known_methods.rs`, shared by `wj check` WJ0015 and the interpreter parity gate), the enumerable collection methods
(`group_by`, `count_by`, `unique`, ...) with argument kinds, result shapes and the Rust runtime name, and the lowering table (`lowering.rs`): one row per std method with a rule per portable target, read from the `@js` /
`@go` / `@example` decorators on `std/rust_core.wji` and `std/enumerable.wji` (docs/design/table-driven-std-surface.md). The enumerable family and the keyed std methods (`sort_by_key`, `min_by_key`, `max_by_key`, `partition`) are rows of `trait Enumerable` (`CoreType::Enumerable`), which `Vec`, `Iterator`, `HashSet` and `HashMap` adapt to; the Rust backend, the interpreter and the analyzer read `enumerable::METHODS`. The Go and JavaScript emitters print a migrated method (`Float`, `Integer`, `Char`, `String`) by interpreting its row; the portable typer reads the row's declared result type.

## Inputs/Outputs
In: a method name and argument count. Out: a `Method` descriptor. For the lowering table: the declared traits with their decorators as text (`RawTrait`, handed over by `typing::core_surface`). Out: `LoweringTable { rows: (CoreType, method) -> Row }`.

## Invariants
- One entry per (name, arity); Rust names are `wj_`-prefixed (they never collide with Rust std inherent methods).
- `std/enumerable.wj` declares the same names (checked by `tests/enumerable_surface_test.rs`); `std/enumerable.wji` has one row per name plus the four keyed std methods (checked by `tests/enumerable_rows_test.rs`).
- The lowering vocabulary (`Guard`, `Hook`, `Modifier`, `Fact`, `Rule`) names type shapes and emitter capabilities, never std methods; its variant counts are pinned by `tests/std_lowering_table_test.rs` (G6). A malformed decorator is an error, never a dropped rule.

## Owns
Which collection methods exist, their argument kinds and result shapes.

## Never decides
Ownership, clones, integer widths (IR solver), how a backend prints a call.

## Allowed imports
None (layer `support`).

## Entry points
`enumerable::lookup`, `enumerable::METHODS`. `lowering::LoweringTable::from_declarations`, `LoweringTable::row`, `Row::select` (the first rule whose guards hold). `std_functions::exists(module, name)`: the functions each std module provides in some engine (generated table `std_functions_table.rs`, gate tests/std_functions_surface_test.rs), used by `check::std_calls` (WJ0002 for `strings.index_of`); `std_functions::{items, item_exists}`: the other items (types, traits, constants, modules, re-exports) of each module whose runtime exports can all be read (`STD_ITEMS` in the same generated file), used by `check::std_calls` (WJ0006 for `use std::fs::File`). `std_modules::{lookup, exists, is_internal}`: the one table of std module names (`MODULES`: each a Windjammer module, a Rust `std` module or macro, internal to the runtime, or more than one), whether `std::<name>` exists at all, and the modules no program may name (`caps`, ADR-0009), used by `check::internal_std`; `check::internal_std` has the test that keeps the table equal to the std sources. `int_receivers::missing_on_int`: the integer methods rustc defines on only signed or only unsigned receivers (WJ0015 for the others, checked by `wj check` and so by the interpreter), `removed_names::{replacement, fix}`: the removed `std::test` spellings and the one canonical name of each (and `(range).reversed()` -> `.rev()`), the single table behind `wj fix` and the machine-applicable fixes of `wj check --fix`.

## Tests
Unit tests in `enumerable.rs`; `tests/enumerable_surface_test.rs`; `tests/std_test_module_test.rs` (the `std::test` set in both modes, the renames); `tests/std_lowering_table_test.rs` (G1, G4-G6, G8), `tests/std_row_examples_test.rs` (G3), `tests/portable_emit_golden_test.rs` (G2), `tests/enumerable_rows_test.rs` (the rows on three backends, a program's own homonyms, the Go refusals); conformance programs `tests/conformance_programs/16x_coll_*.wj`.
