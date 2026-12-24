# src/typing/

## Purpose
The single owner of static types (option C, `docs/design/numeric-width-redesign.md` section 7). Stage C1 holds the
typed surface of the Rust core types (`std/rust_core.wji`): `Vec`, `VecDeque`, `HashMap`, `BTreeMap`, `HashSet`,
`BTreeSet`, `Option`, `Result`, `String`, and the methods of every integer and float type (`Integer<T>`, `Float<T>`: `T` is the receiver's own type).

The typed IR, part 1 (one front end), types every expression of a function body from the core surface and the program's own declarations. It is shadow only: no refusal and no code comes from it. Each module uses only modules above it (`tests/typed_declarations_test.rs`):
- `value_type.rs` what a value is; `type_parameters.rs` what `T` stands for in one use (open in a call: no argument fixes it yet)
- `signature.rs` what a call takes and gives; `declarations.rs` the program's fields, variants and signatures
- `typed_body.rs` what is recorded per expression; `core_signatures.rs` the core surface as signatures
- `operand_types.rs` literals and operators; `pattern_types.rs` the names a pattern binds; `scope.rs` the locals; `names.rs` every other name
- `expr_types.rs` the walk over statements and expressions, the only recursive part

## Inputs/Outputs
In: a receiver's static type, a method name, a turbofish. Out: the instantiated parameter and result types.
In: a function, `Declarations`, the solver's widths and ownership facts (`Solved`, `ParamUses`, filled by `ir::typed`). Out: `TypedBody`, per expression its `ValueType`, the width it is converted to, and what a read does to the value (`Use`).

## Invariants
- The surface is data (`std/rust_core.wji`, Windjammer syntax), parsed once with the Windjammer parser.
- Every entry agrees with rustc (`tests/core_surface_rustc_test.rs`).
- `usize` in a parameter is an index slot and in a result an index source (ADR-0028); `usize` stays a first-class type.

- `ValueType` and `Use` record meaning, never an output language's spelling: text is one type, a borrow is not a type, a number has its exact width, and a type only Rust has is `Opaque(BackendType)`. `Use` is ADR-0017's facts: `Moved` is `consumed`, `Changed` is `mutated` / `lent_mut`, `Copied` is `needs_copy`, `Shared` is a use that is none of these.
- What no declaration or use fixes is `Opaque` with a reason, never a guess, and so is a use that depends on a larger value (`None`). The count over tests/conformance_programs may only fall (`tests/golden/ir_opaque_exprs.txt`).

## Owns
Which core-type methods exist and their types; the static type of every expression (shadow).

## Never decides
Widths (the IR numeric solver does), ownership, how a backend prints a call.

## Allowed imports
Layer `types`. May import: intrinsics (the built-in functions' names), lexer, parser, parser_impl, stdlib_surface (the lowering table's plain-text input types), type_classification.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

## Entry points
`core_surface::method_signature`, `core_surface::declared`, `core_surface::entries`; `CoreSurface` reads each `trait` of the surface on first use (split by a line scan; signatures by the parser; attribute lines by `read_decorator`, compared with the parser by a unit test), and `lowering_on_demand()` builds the lowering rows of a trait on first use; `std/enumerable.wji` is read with it as rows only (its traits join the lowering table and the portable typer, never `entries()` or the rustc gate; `CoreSurface::parse_sources` for the gates); `CoreSurface::lowering()` / `declared_traits()` (every row, for the gates) hand the `@js` / `@go` / `@example` decorators of the declarations to `stdlib_surface::lowering` (docs/design/table-driven-std-surface.md).

`expr_types::type_function` types a function; `ir::typed::type_module` runs it over a module.

## Tests
`tests/typed_declarations_test.rs` (declared types, the module order); `tests/ir_opaque_exprs_test.rs` (the count, a planted untyped form, and what the types and uses say). Unit tests in `core_surface.rs`; `tests/core_surface_rustc_test.rs` (every entry type-checks in rustc).
Run: `cargo test --lib typing::`.
