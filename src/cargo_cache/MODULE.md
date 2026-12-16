# src/cargo_cache/

## Purpose
Central Cargo target directory outside project repos so artifacts are shared across projects.

## Inputs/Outputs
In: target kind. Out: a path and configured `Command`s.

## Invariants
- Reads the cache-location env vars; keep such reads here rather than in core code.

## Owns
Cache root and cargo command setup.

## Never decides
Compilation.

## Allowed imports
Layer `driver`. May import: every module in a lower layer (support < syntax < resolve < types < ownership < ir < backend < tooling). No known violations.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

- `crate_version`: the `version` of every generated crate is `0.1.0+wj<hash of its directory>`; cargo identifies a root package in the shared target by name and version only, so same-named crates (directories with one name, every test crate) must differ there (pilot 6 finding 1). Gate: tests/run_identity_test.rs.

- `evict` (size budget, `WJ_CACHE_MAX_GIB`): evicts only at the granularity cargo can rebuild: a whole `incremental/<session>` directory, or a whole unit (`.fingerprint/<name>-<hash>`, `build/<name>-<hash>` and every `deps/` file with that hash, removed together), least recently used first. It never deletes a single file from `build/` or `deps/` (that leaves cargo's fingerprints saying "fresh" over missing `bindgen.rs`, rlibs, linker inputs). It sweeps only a tree carrying the `.wj-cache-root` marker, which wj writes into the trees it creates (`cargo-target/shared`, `verify`); a compiler's own `debug/` / `release/` and any directory wj did not create have none and are never touched. A tree over budget that cannot be evicted safely gives one warning line. Gate: tests/cargo_cache_evict_test.rs.

- `host_lru` (interpreter host caches, `WJ_HOST_CACHE_MAX_GIB`, default 5): `<cache>/host` (crate hosts, bridge libraries, the shared `crates-target`) is content-addressed and rebuilt on a miss, so it only grows. Every hit and build writes a `.wj-last-used` stamp into the entry; after a build, and on `wj cache prune`, whole entries are evicted oldest stamp first down to the ceiling, together with the evicted key's own units in `crates-target`. An entry a live build or run holds (`host_lru::hold`, the shared lock of `active.rs`) is never evicted; the lock is std's portable file lock, the same on every OS. Gate: tests/host_cache_lru_test.rs.

- `build_profile::own_bin_names`: the `[[bin]]` names of a run work directory carry its identity, because the version above separates build units but not the final executable path (`<profile>/<bin name>`). `wj build` keeps its documented names and holds `hold_final_executables` until it has copied the executable. Gate: tests/run_exe_identity_test.rs.

- `entries`: directories of content-addressed `<key>.json` entries shared by checkouts (`analysis/`, `verdicts/`). Writers hold the directory's shared lock; `wj cache prune` skips a held directory and drops entries older than 30 days. Gate: tests/shared_analysis_cache_test.rs.

## Entry points
`cache_root`, `target_dir(kind)`, `configure_cargo_command`, `apply_lean_build_env` (src/cargo_cache/mod.rs); `build_profile::{apply_fast_dev_env, executables_from_cargo_json, publish_executables}` (the dev profile and documented-binary-location step shared by `wj build` and `wj run --compiled`).

## Tests
Inline unit tests in src/cargo_cache/mod.rs; tests/cargo_cache_evict_test.rs, tests/cargo_cache_active_test.rs.
Run: `cargo test --release --test all <filter>`; architecture rules: `cargo test --release --test all architecture`.
