# src/codegen/rust/

## Purpose
The Rust backend: expression, statement, item, type and call-site generation split into ~90 files around `CodeGenerator` (generator.rs).

## Inputs/Outputs
In: `Program` + analyzer output + registry. Out: a Rust source string.

## Invariants
- Largest and most heuristic part of the compiler: `ir_call_site/call_site_coercion.rs` (one 3,767-line function) exceeds the 2,000-line limit (ratcheted in docs/architecture-allowlist.toml). `generator.rs` keeps the `CodeGenerator` struct and its constructors; its other methods are in `generator/`, one module per concern.
- `function_generation_prepare/` (function setup: parameter-use queries, borrow promotion, registry registration and refresh) and `ir_call_site/` (IR call-site argument coercion) hold one module per concern; every file stays at or below 1,500 lines (`tests/codegen_split_module_size_test.rs`, which lists the one oversize exception and its shrink-only cap).
- `signature_promotion/` (which of several signatures a call site uses: converged, refreshed, stub or stdlib homonym) holds one module per concern.
- Functions over 300 lines are allow-listed and may not grow.
- `function_formal_parameter_generation.rs` decides each formal parameter as a list of rules in a fixed order (`decide_formal`): a rule returns `Break(formal)` or goes on with the facts it found. The rules are in `function_formal_parameter_generation/`; moving one changes which formals win.
- New code must not add ownership/clone/width decisions here; put them in the IR solvers.
- Definitions are found by identity, never by name (C3): an item inside an inline module takes its analysis by `AnalyzedFunction::is_analysis_of`, its IR function by name plus `module_path`, and refreshes only its module-qualified registry key (`current_module_path`).
- Integer widths are converging on the numeric solver (C4, ADR-0028): `solver_widths.rs` is the only reader of the solver's width facts (`literal_widths`, `solver_local_widths`, `index_source_widths`, `usize_conversions`); literal suffixes, let widths, binary operands the solver agrees on and NUM-USIZE-TO-INT conversions come from it, and the legacy width deciders (binary peer logic, let paints, branch/return casts) run only where it answers `None`. `assignment_target_type.rs` holds the W5 assignment-target width lookup (return, assignment and match-arm `usize` -> int casts), which stays until the solver places those conversions.
- Clone insertion is converging on the semantic layer (convergence plan C6): `move_at_last_use.rs` publishes the liveness fact (`ir::liveness`) to every reuse-clone query, so the last use of an owned binding always moves; "is it read again?" questions go to `read_after_current_statement` (the same fact), never to a statement scan.
- `element_borrow_conflict.rs`: a read-only `let j = v[i]` borrows the element unless `v` is changed (assignment, `&mut self` method by declaration) before the last read of `j`; then the element is copied (E0502).
- `edit_arg_conflict.rs`: `f(edit x, x)` reads `x` into a temporary before the call lends it (E0503 / E0502); every other call is printed as it was.

## Owns
Rust text emission: `expression_generation`, `statement` files, `function_generation_*`, `data_structure_generation`, `method_receiver_resolution` (module function vs value method), `untyped_let_value` (string-literal arms of an unannotated `let`), `struct_field_coercion` (if-arm text tails for String fields), `list_literal_context` (ADR-0014 list-vs-array decision), `import_generation/module_position` (where the file sits in the generated tree: from the output and source roots the driver names and a host crate's `mod` items, never directory names), `same_crate_callee` (callee identity: resolver paths, `use` imports beside same-named methods, a file's own functions before other modules' homonyms), `callee_identity` (a bare or qualified call's signature by declaration: own file, import alias, then the global registry), `binding_identity` (`Self` locals, reference-bound match payloads, copies for consuming calls on reused receivers), `optional_chain_lowering` (`a?.b` as `as_ref().map/and_then`), `call_expression_generation/`, `inline_module_items` (items of an inline `mod`), `ir_call_site/` (IR call-site coercion, one module per concern), `ir_cutover_config` (`IrCutoverConfig`, which flags read the IR instead of the legacy analyzer), `signature_promotion`, `formal_slot` (a declared formal's slot in a registry signature past an implicit `self`).

## Never decides
Cross-function ownership policy, numeric inference, module resolution.

## Allowed imports
Layer `backend`. May import: every module in a lower layer (support < syntax < resolve < types < ownership < ir). Known violations (tracked in docs/architecture-allowlist.toml, may only shrink): `compiler`, `linter`.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

## Entry points
`CodeGenerator::new` / `generate_program` (generator.rs); `backend.rs` implements `CodegenBackend`.

## Tests
tests/codegen_*_test.rs and tests/*bug_*_test.rs regression files.
Run: `cargo test --release --test all <filter>`; architecture rules: `cargo test --release --test all architecture`.

## Source maps
`source_map_align.rs` builds the `.wj` -> `.rs` line map by aligning the two texts (functions by name, statements level by level when the shapes agree); written as `<file>.rs.map` when `CompilerConfig::emit_source_maps` (`wj build --source-maps` / `--check`). The generator itself no longer tracks lines.
`durable_lowering`: wraps a `durable fn` body in `durable::run` and each step-site call in `durable::step` (sites come from `CompilerConfig::durable_steps`).
`extension_trait_lowering`: an inherent `impl T` on a type imported from a dependency package (Rust E0116) is emitted as `pub trait <T>Ext_<module>` plus `impl <trait> for T`. Methods drop `mut` on parameters and `pub`; the trait is `pub` if any method is. Every other module of the package imports it by name, `super::`-relative (`set_package_scope` lists the package's traits, `lone_script_modules::set_file` those of an entry-file build); a dependent file imports it from `metadata.json` `extension_traits` only when it imports from that dependency (`extension_trait_imports`, called by `program_generation.rs`; a file with child modules imports it inside each function body instead, `function_scope_trait_imports`, because the children's `use super::*` would see it). Inherent beats extension and two imported packages' methods is WJ0223, the rule the interpreter applies too (`resolve::ExtensionCall`).
