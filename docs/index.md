---
status: current
last_verified: d564ce7ccfa2
---
# Windjammer documentation

Windjammer is a high-level language that compiles to Rust with inferred ownership. Pick your path.

## I want to try it
- [README quickstart](../README.md#quickstart): build, run a file, see the generated Rust.
- [Why Windjammer](WHY.md): honest comparisons and non-goals.
- [Coming from Rust, Go, Python or TypeScript](agent/cheatsheet_from_rust.md) (the other cheatsheets sit next to it).
- [Keywords](https://jeffreyfriedman.github.io/windjammer/reference/keywords.md), [standard library](https://jeffreyfriedman.github.io/windjammer/reference/stdlib.md), [error codes](https://jeffreyfriedman.github.io/windjammer/reference/errors.md), [CLI](https://jeffreyfriedman.github.io/windjammer/reference/cli.md).

## I am an AI agent (or I configure one)
- [Windjammer for agents](agent/WINDJAMMER_FOR_AGENTS.md): the 2 KB sheet; every example is executed in CI.
- [Windjammer reference for agents](agent/WINDJAMMER_REFERENCE.md): the full guide (loop, idioms, pitfalls), searchable with `wj docs <terms>`.
- [llms.txt](https://jeffreyfriedman.github.io/windjammer/llms.txt) (index) and [llms-full.txt](https://jeffreyfriedman.github.io/windjammer/llms-full.txt) (everything inline), generated.
- MCP server: [crates/windjammer-mcp](../crates/windjammer-mcp/README.md). JSON diagnostics: `wj check --json`.
- Benchmark: [bench/agent-dx](../bench/agent-dx/README.md).

## I want to understand or change the compiler
- [Architecture](ARCHITECTURE.md), [ADRs](adr/README.md), [known gaps](known-gaps.md), [roadmap](../ROADMAP.md).
- [Repository instructions for agents and contributors](../AGENTS.md), [CONTRIBUTING](../CONTRIBUTING.md).
- [Full documentation index](README.md) with the truth status of every document.

## How these docs stay true
Generated references, executed examples and a claims lint: [CONTRIBUTING-docs.md](CONTRIBUTING-docs.md).
