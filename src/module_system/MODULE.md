# src/module_system/

## Purpose
Module discovery and import resolution: builds the module tree from directories and `mod.wj`, resolves imports, generates `lib.rs`/`mod.rs`.

## Inputs/Outputs
In: project root path. Out: `ModuleTree`, generated module files.

## Invariants
- Directory structure is the source of truth; explicit `pub mod`/`pub use` are respected.

## Owns
Module graph and resolution.

## Never decides
Type or ownership analysis.

## Allowed imports
Layer `resolve`. May import: every module in a lower layer (support < syntax). No known violations.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

## Entry points
`discover_nested_modules`, `generate_lib_rs`, `generate_mod_rs_for_submodule` (src/module_system/mod.rs).
`GENERATED_MOD_RS_HEADER`, `is_generated_mod_rs`: the first line of every `mod.rs` a build writes, and the one check that
tells such a file from hand-written Rust.
`sources::{wj_files_under, program_sources}`: the one `.wj` walker (behind `compiler::find_wj_files`) and the files +
module paths of a program, shared by the compiler, the resolver and the interpreter.
`sources::{entry_files, build_inputs}`: the files a compiled build of a path translates (a lone file plus the sibling
modules its `use` lines reach), shared by `wj build` and the `wj test` harness so both declare the same modules.
`script_modules::{walk, reached_files, start_of}`: the modules a program started from one file reaches; one walk for the
checker (`Reach::Build`, every file a build or a run can load) and the interpreter (`Reach::Roots`).
`sources::package_crate_root`: the package and crate root a test file runs in, for the interpreter and `wj test`'s checks.
`project::{resolve_run_target, bin_targets, find_manifest_dir}`: go-style `wj run` discovery (`wj.toml` upward,
`--bin`, `cmd/<name>/main.wj`, `src/bin/<name>.wj`), shared by interpreted and compiled runs.
`project::{entry_module_roots, script_module_roots, is_crate_root_entry}`: where a single-file run or build looks its
modules up (a crate root owns its directory; a script also reaches its package), shared by the interpreter's
`script_sources` and the compiler's `lone_script_modules`.

## Tests
tests/module_declaration*_test.rs and inline tests.
Run: `cargo test --release --test all <filter>`; architecture rules: `cargo test --release --test all architecture`.
