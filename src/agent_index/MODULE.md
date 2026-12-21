# src/agent_index/

## Purpose
Generates agent-facing index artifacts for MCP resources and tools, the offline docs index behind `wj docs <query>` (`docs_search.rs`) and the verified-example manifest (`verified.rs`).

## Inputs/Outputs
In: output path, `std/`, `agent_index/builtins.txt`, `docs/agent/*.md`, `examples/verified/*.wj`. Out: `errors.json`, `stdlib.json`, `spec.json`, `docs_index.json`, `examples/verified/manifest.json`.

## Invariants
- Deterministic output (docs index is sorted; no timestamps).
- Every output is build output (gitignored): `wj agent-index -o agent_index` writes it in the release and package steps. `wj docs` does not read that `docs_index.json`: the binary embeds the index's sources (`build.rs`, `embed_docs_sources`; std through `embedded_assets`) and builds the same index in memory (`docs_search::embedded_index`), so every build answers the same in every directory; `tests/verified_examples_test.rs` checks that the docs index and the verified-example manifest render deterministically and that the manifest lists every program.

## Owns
Index generation and search ranking (`docs_search::search`), example header parsing (`verified::parse_header`).

## Never decides
Compilation.

## Allowed imports
Layer `tooling`. May import: every module in a lower layer (support < syntax < resolve < types < ownership < ir < backend). No known violations.
Contract: docs/MODULE_MAP.toml; enforced by tests/architecture.rs.

## Entry points
`generate_agent_index` (src/agent_index/mod.rs).

## Tests
`tests/verified_examples_test.rs` (corpus oracle, lint, compiled path, freshness), `tests/agent_docs_test.rs` (doc code blocks, `wj docs`, `wj check --json`), MCP `crates/windjammer-mcp/tests/agent_tools_test.rs`.
Run: `cargo test --release --test all <filter>`; architecture rules: `cargo test --release --test all architecture`.
