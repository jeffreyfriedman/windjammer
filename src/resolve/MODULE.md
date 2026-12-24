# resolve

Identity-based name resolution, run in **shadow mode** for diagnostics; the interpreter loader binds names with it, and codegen asks it one question today: `same_crate_callee_key` (is this qualified callee a same-crate definition, through `use` aliases, `self::`, `super::`).

## Purpose
Every definition gets a `DefId`; every call expression resolves to a `Res`: `Def(DefId)`, `Local`,
`Prim`, `Unresolved(Reason)`, `Ambiguous(Vec<DefId>)` or (method calls on unknown receivers)
`MethodCandidates(Vec<DefId>)`. Ambiguity is an error, never a collision set.

## Inputs / outputs
- In: `&[ParsedFile]` (module path + parser `Program`). Pure; no IO, no globals.
- Out: `ResolvedProgram { collected (DefTable + scopes), calls: Vec<CallResolution>, report }`.
- Data for fact passes (ADR-0021): `fn_refs` (functions named as values), `CallResolution::{str_args, ident_args}`, `Collected::decls` (function def -> declaration), `Collected::trait_decls` (trait def -> declaration) and `ImplInfo::block` (each impl's block, with the trait its scope resolves in `trait_def`: `wj check`'s semantic index reads both).
- `ResolveReport`: counts (resolved / method_candidates / unresolved / ambiguous, by reason) + diagnostics.

## Pipeline (files)
1. `collect.rs` - allocate defs, module scopes, impls, bodies.
2. `lookup.rs`  - scope lookup (items, `use`, alias, glob, `pub use`, `crate/self/super`), impl linking. A glob of an external crate (`use std::*`) binds its members, never the extern prelude's roots (`std`, `core`, `alloc`); a type alias's members are its target's, an external target included (`type F = std::fs::File`: `F::open` is `std::fs::File::open`).
   `meanings.rs` - everything a path can mean, std included, for the std path check: a module's own names hide its globs, a glob brings in what every module it reaches has, and a std glob what std declares.
   `near.rs` - where a bare import starts (`use one::get`): the module beside the file, or the folder's own when it has that name, else the crate root. `place_imports` writes the first two down as `crate::..` paths, so every lookup after it agrees with the compiled build; `unclear_imports` reports the imports whose first word names two modules (WJ0225, the one check `wj check`, the builds and the interpreter share).
3. `paths.rs`   - callee paths: `f`, `mod::f`, `Type::assoc`, `Self::assoc`, `Trait::m`, `Enum::V`.
4. `walk.rs`    - walks bodies, tracks locals (shadowing), emits `CallResolution`s.
5. `visibility.rs` - Rust's privacy rule (`private_uses`): a private item called, imported (`use`) or re-exported (`pub use`) outside its module and that module's descendants. The one check `wj check`, `wj build` and the interpreter share (WJ0019).
6. `reexports.rs` - ADR-0040: `implicit_reexports` resolves every `use` and resolved path call a second time with the implicit child re-export rule switched off (`Collected::explicit_only`) and reports each step the two resolutions disagree on (WJ0194, with the `pub use` line that fixes it). Decided by declaration: the declaring module and its parent, never names.
`def.rs` / `res.rs` / `uses.rs` / `prelude.rs` are data + normalization.

## Invariants
- A path written in a dependency crate falls back to that crate's root and to the other mounted packages, never to the program's modules (`outer_roots`, `seen_from`).
- A free name resolves through scope only; methods live in impls and never compete with free fns.
- Inherent assoc items beat trait items; two trait impls providing the same name are `Ambiguous`.
- Extension methods (an inherent impl a package adds to another package's type, `ExtensionCall`): the type's own inherent method wins; only the calling module's own package and the packages it imports (`use pkg::..`) are candidates; two is WJ0223, none (with nothing else answering) WJ0015. `wj check`, `wj build`'s gate and the interpreter's loader all read it.
- Unknown-receiver method calls are filtered by name and arity only (no name heuristics beyond that).
- `Unresolved(External)` = provided outside the program (std/runtime/other crate); `NotFound` is a bug or user error.

- A module re-exports the public items of its child modules (`pub mod http_server` in `adapters/mod.wj` makes `crate::adapters::serve` the function in `http_server`), the shape the generated `mod.rs` has.
- `resolve_program_with_crates(files, crate_names)`: inside a dependency crate mounted at `crate_names`, `crate::` is that crate's root (`Collected::crate_root_of`); plain `resolve_program` has none.

- A module-dot call (`fs.write(..)` with `use std::fs`, `util.save()` for a program module) is the same call as `fs::write(..)` / `util::save()`: same `CallKind::Path`, same `Res` (`walk::module_dot_call`), only when the receiver is in scope, not a local, and the path resolves outside the program or to a function. The effect and taint passes therefore have one classification for both spellings (gate: tests/effect_spelling_test.rs, scripts/wj/effect_spelling_gate.wj).

## Owns / never decides
Owns: identity and lexical resolution. Never decides: types of expressions, ownership, codegen shape.

## Allowed imports
`crate::parser::ast`, `crate::source_map`. Not `analyzer`, `codegen`, `compiler`.

## Entry points
`resolve_program`, `module_path_from_file`; `collect_scopes` (the module scopes alone, for a pass that resolves paths as written, such as `check::std_calls`; `Collected::module_at`, `child_module_named` place a file or a `mod` in them); driver hook: `compiler::resolve_project_shadow`.

## Testing
`cargo test --release --test all resolve_` (core, imports, fixtures, shadow). Shadow diffs:
`docs/resolve-shadow-diffs.md` (regenerate via the ignored `write_shadow_diffs_doc` test).
