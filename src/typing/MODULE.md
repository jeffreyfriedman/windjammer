# src/typing/

## Purpose
The single owner of static types (option C, `docs/design/numeric-width-redesign.md` section 7). Stage C1 holds the
typed surface of the Rust core types (`std/rust_core.wji`): `Vec`, `VecDeque`, `HashMap`, `BTreeMap`, `HashSet`,
`BTreeSet`, `Option`, `Result`, `String`, and the methods of every integer and float type (`Integer<T>`, `Float<T>`: `T` is the receiver's own type).

The typed IR, part 1 (one front end), records what a value is, never how an output language spells it. Shadow only. Each module uses only modules above it (`tests/typed_declarations_test.rs`):
- `value_type.rs` what a value is; `type_parameters.rs` what `T` stands for in one use
- `signature.rs` what a call takes and gives; `declarations.rs` the program's fields, variants and signatures

## Inputs/Outputs
In: a receiver's static type, a method name, a turbofish. Out: the instantiated parameter and result types.
In: a program. Out: `Declarations`, the `ValueType` of every field, variant, constant and signature.

## Invariants
- The surface is data (`std/rust_core.wji`, Windjammer syntax), parsed once with the Windjammer parser.
- Every entry agrees with rustc (`tests/core_surface_rustc_test.rs`).
- `usize` in a parameter is an index slot and in a result an index source (ADR-0028); `usize` stays a first-class type.

- `ValueType` records meaning, never an output language's spelling: text is one type, a borrow is not a type, a number has its exact width, and a type only Rust has is `Opaque(BackendType)`.
- What no declaration says is `Opaque` with a reason, never a guess.

## Owns
Which core-type methods exist and their types; what a declared type is as a value type.

## Never decides
Widths (the IR numeric solver does), ownership, how a backend prints a call.

## Allowed imports
Layer `types`. May import: lexer, parser, parser_impl, stdlib_surface (the lowering table's plain-text input types), type_classification.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

## Entry points
`core_surface::method_signature`, `core_surface::declared`, `core_surface::entries`; `CoreSurface` reads each `trait` of the surface on first use (split by a line scan; signatures by the parser; attribute lines by `read_decorator`, compared with the parser by a unit test), and `lowering_on_demand()` builds the lowering rows of a trait on first use; `std/enumerable.wji` is read with it as rows only (its traits join the lowering table and the portable typer, never `entries()` or the rustc gate; `CoreSurface::parse_sources` for the gates); `CoreSurface::lowering()` / `declared_traits()` (every row, for the gates) hand the `@js` / `@go` / `@example` decorators of the declarations to `stdlib_surface::lowering` (docs/design/table-driven-std-surface.md).

`declarations::Declarations::of` reads a program.

## Tests
`tests/typed_declarations_test.rs` (declared types, the module order). Unit tests in `core_surface.rs`; `tests/core_surface_rustc_test.rs` (every entry type-checks in rustc).
Run: `cargo test --lib typing::`.
