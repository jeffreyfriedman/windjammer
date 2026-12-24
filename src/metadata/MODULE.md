# src/metadata/

## Purpose
Cross-file/cross-crate metadata (`.wj.meta`, cached under `.wj-cache/` or, without a manifest, under `<cache root>/meta` where the shared cache root is an explicit parameter (this module reads no environment and no temp dir: tests/metadata_ambient_ratchet_test.rs), never beside a source; see docs/metadata-data-model.md): serialized function signatures, struct fields and trait impls so later compilations can infer across module boundaries.

## Inputs/Outputs
In: analyzed items. Out/In: JSON metadata files and loaders (`load_struct_field_types_from_file`, `meta_cache_path`).

## Invariants
- Format changes must stay backward readable by `compiler`.
- Loaders tolerate missing files.
- A build never reads the cached `.wj.meta` of a file it compiles before it has written it itself (`build_sidecars.rs`; `tests/cold_warm_determinism_test.rs`).
- A `.wj.meta` outside a cache location is a legacy sidecar: never read (only the embedded `stdlib_meta/` is trusted); `legacy_sidecars.rs` finds and removes them.
- `type_derives.rs`: which generated types derive `Serialize`; written as `serde_types` in a crate's `metadata.json` and read back so derive inference decides a dependency type's serde support from its declaration.
- `projectless_key.rs`: a manifest-less program keeps ONE cache entry per module file at `<cache>/meta/<file key>/<rel>.wj.meta`; the file key is the hash of that file's own closure (itself, the modules its `use` declarations reach, its own `mod` children), found by following imports with `stat`s, never by listing directories: startup never scales with the cwd, its siblings or a parent holding other repos (tests/projectless_closure_test.rs). Editing the entry file leaves its peers' entries where they were; editing a file moves only the entries of the files that depend on it (tests/projectless_peers_test.rs). Readers look each module of the program's closure up by its own key. The CLI registers the program entry (`set_program_entry`) for dir-based keys (`tree_key`: check caches); per-file facts are memoised per process while the file is unchanged.
- Nothing writes next to a source file (`tests/sidecar_hygiene_test.rs`).

## Owns
Metadata schema, cache paths, signature filters.

## Never decides
Analysis itself; codegen.

## Allowed imports
Layer `tooling`. May import: every module in a lower layer (support < syntax < resolve < types < ownership < ir < backend). Known violations (tracked in docs/architecture-allowlist.toml, may only shrink): `compiler`.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

## Entry points
`extract_struct_field_types` (struct fields and, from `variant_payloads`, tuple-variant payload types keyed `Enum::Variant`), `collect_variant_payloads`, `load_merged_external_struct_fields`, `meta_cache_path` (src/metadata/mod.rs).

## Tests
src/metadata/tests.rs; cross-crate behavior in tests/compiler_*.
Run: `cargo test --release --test all <filter>`; architecture rules: `cargo test --release --test all architecture`.

## Extension traits
`extension_traits.rs` scans a generated crate for traits tagged with the `wj-extension-trait` marker and lists them (`module::Trait`) in `CrateMetadata.extension_traits`; downstream builds record them (aliased by crate) in `SignatureRegistry::dependency_extension_traits` so callers import them.
