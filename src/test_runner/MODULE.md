# test_runner

## Purpose
Implement `wj test`: discover Windjammer tests, compile them into a throw-away
harness crate next to the project library, run `cargo test`, report.

## Inputs/Outputs
In: `TestRunOptions` (path, filter, `list`, `allow_empty`, library/layout flags).
Out: process exit status (non-zero on test failure, scan errors, or zero tests),
human or JSON report.

Before either engine runs a test, `check::build_gates::stop_tests` runs the checks that stop a build over the program of
the selected test files.

## Files
- `test_discovery.rs` — walks the root, decides which files to parse, returns `Discovery`
  (files with tests, per-file errors) and assigns collision-free module names.
- `test_extraction.rs` — pure AST walk: `@test`/`test_*` functions at top level, in inline
  `mod`s and receiver-less `impl` functions.
- `test_harness.rs` — pure helpers: filter selection, `#[test]` marking, harness `lib.rs`.
- `test_execution.rs` — library compile, FFI copy, harness crate generation (IO).
- `session.rs`: `share_caches()`, the one setup every command that checks or interprets calls first. It installs the registry layer, the per-file analysis cache and the interpreter's run facts (content- and build-keyed, atomic writes). Gate: tests/shared_caches_test.rs. It lives here, not in `cli`: `cli`, `src/bin` and
  windjammer-mcp may import `test_runner`, and `test_runner` may not import `cli` (docs/MODULE_MAP.toml).
- `layout_detect.rs`, `options.rs`, `test_reporting.rs`, `util.rs`.

## Invariants
- The naming rule lives in `crate::test_module_gate` (shared with module-system gating).
- One bad file never hides the others; all scan errors are reported together and are fatal.
- Finding zero tests (or a filter matching none) is an error unless `--allow-empty`.
- The harness `lib.rs` declares exactly the modules that were compiled.
- Module names are unique: stem if unique, else root-relative path joined by `__`.

## Owns
Test discovery/extraction, harness crate generation, filter selection, test reporting.

## Never decides
Ownership/codegen behavior, which cargo features a project uses.

## Allowed imports
`lexer`, `parser`, `compiler` (build entry points), `cargo_cache`, `config`, `test_module_gate`; `session.rs` also `analyzer`, `check`, `interpreter`.

## Entry points
`run_tests`, `run_tests_with_options`, `session::share_caches`.

## Test
`cargo test --lib test_runner`, `cargo test --release --test all wj_test_`.
