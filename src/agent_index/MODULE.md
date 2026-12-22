# src/agent_index/

## Purpose
Generates agent-facing index artifacts for MCP resources and tools, the offline docs index behind `wj docs <query>` (`docs_search.rs`) and the verified-example manifest (`verified.rs`).

## Inputs/Outputs
In: output path, and the sources compiled into the binary (`std/`, `agent_index/builtins.txt`, `docs/agent/*.md`, `examples/verified/*.wj`, `registry/diagnostics/`). Out, all under the output path: `errors.json`, `stdlib.json`, `spec.json`, `docs_index.json`, `verified_manifest.json`, `index_meta.json` and the other `ARTIFACTS`.

## Invariants
- Deterministic output (docs index is sorted; no timestamps).
- Every output is build output (gitignored): `wj agent-index -o agent_index` writes it in the release and package steps. `wj docs` does not read that `docs_index.json`: the binary embeds the index's sources (`build.rs`, `embed_docs_sources`; std through `embedded_assets`) and builds the same index in memory (`docs_search::embedded_index`), so every build answers the same in every directory. `wj agent-index` writes only under its output path (never under a path build.rs watches: build_rerun_stability_test::agent_index_writes_only_under_its_output), and MCP serves a fresh render, reading a built file only when the render fails (`load_artifact`); `tests/verified_examples_test.rs` checks that the docs index and the verified-example manifest render deterministically and that the manifest lists every program.

## Owns
Index generation and search ranking (`docs_search::search`), example header parsing (`verified::parse_header`).

## Never decides
Compilation.

## Allowed imports
Layer `tooling`. May import: every module in a lower layer (support < syntax < resolve < types < ownership < ir < backend), and `diagnostics` for the code registry. No known violations.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

## Entry points
`generate_agent_index` (src/agent_index/mod.rs).

## Tests
`tests/verified_examples_test.rs` (corpus oracle, lint, compiled path, freshness), `tests/agent_docs_test.rs` (doc code blocks, `wj docs`, `wj check --json`), MCP `crates/windjammer-mcp/tests/agent_tools_test.rs`.
Run: `cargo test --release --test all <filter>`; architecture rules: `cargo test --release --test all architecture`.
