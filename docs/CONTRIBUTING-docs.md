---
status: current
last_verified: 04c23fa8fcb0
---
# Keeping documentation true

Docs are verified against the code, not trusted. `tools/docs_truth/` holds the checks; `wj-docs` runs them
and `tests/docs_truth_test.rs` runs the same code under `cargo test` (so `make test` includes it).
Commands: `scripts/docs_gen.sh` (regenerate), `--check` (drift only), `--verify` (everything), `make docs-check`.

## 1. Generated files (never hand-edit)
No generated file is committed: every one is built by the docs pipeline and listed in `.gitignore` (`genfiles::PUBLISHED`). `wj-docs build` (run by every `wj-docs` command, `scripts/docs_gen.sh`, `docs_truth_test` and the promise tests) writes the reference pages, the book reference pages, `llms*.txt` and the error catalog in place, and `book.yml` runs it before `mdbook build` and serves them: the site root has `/llms.txt`, `/llms-full.txt` and `/reference/`. They carry a `GENERATED FILE` header. Whole-repo aggregates (`metrics.json`, `deps.md`, `deps.dot`) are *published*: `scripts/docs_gen.sh --out [DIR]` (`wj-docs gen --out`) builds them into `target/docs-gen/` when needed, and they are never committed (`.gitignore` lists them, and the `gen` check fails if one is tracked or a tracked file carries a `GENERATED` header that is not registered). Sources of truth:

| File | Source in code |
|------|----------------|
| `reference/cli.md` | clap definitions, `src/bin/wj_cli_args.rs` |
| `reference/keywords.md` | `src/lexer/keywords.rs` (pinned to the lexer by tests); operators derived by lexing |
| `reference/intrinsics.md` | `src/intrinsics/mod.rs` |
| `reference/errors.md` | `src/error_codes.rs`, `src/error_catalog.rs`, `src/linter/codes.rs` |
| `reference/targets.md` | `tests/conformance_programs/SUPPORT.toml` + corpus |
| `reference/stdlib.md` | scan of `std/**/*.wj` |
| `target/docs-gen/metrics.json` (published) | computed counts (see below) |
| `target/docs-gen/deps.md`, `deps.dot` (published) | module dependency graph from `crate::` references in `src/` and `docs/MODULE_MAP.toml`, `tools/docs_truth/gen_deps.rs` |
| `/llms.txt`, `/llms-full.txt` | `tools/docs_truth/gen_llms.rs`: index and inline bundle of the agent guide, CLI/targets/keywords references, MCP tool manifest and known gaps (a missing source fails the check) |

Adding a generator: write `fn(&Ctx) -> String`, register it in `genfiles::PUBLISHED` and `.gitignore`. A tracked file with a
`GENERATED` header, a published file that is tracked, missing from `.gitignore`, unrenderable or nondeterministic, and any
hand-written page under `docs/reference/` other than its `README.md` fails the `gen` check.

The agent index is built too: `agent_index/{errors,effects_taint,stdlib,spec,changelog,lint_policy,docs_index,index_meta}.json` come from
`wj agent-index -o agent_index`, which `publish.yml` and the release job run before packaging (`Cargo.toml` `include` ships them;
`builtins.txt` is hand-written and committed). Tests and the MCP server render them in memory. `wj docs` does not read `docs_index.json`:
the binary embeds the index's sources (`docs/agent/*.md`, `examples/verified/*.wj`, `builtins.txt` and std) and builds
the same index in memory, so every build answers the same in every directory.

## 2. Regions in hand-written docs
`<!-- wj:gen name=NAME [key=value] -->` ... `<!-- wj:end -->` is rewritten by `scripts/docs_gen.sh`.
Names: `cli_commands`, `targets_summary`, `adr_index`, `lint_range`, `metric key=K`, plus every file generator (`cli`, `errors`, ...).

## 3. Executable examples
Every ```` ```windjammer ```` / ```` ```wj ```` fence in Markdown and rustdoc must parse (a fragment is retried as a `fn main` body).
Annotations: `wj,ignore` | `wj,check` (analyzer) | `wj,run` | `wj,should_fail` | `wj,should_fail=WJ0007` (error carries the code) |
`wj,should_fail=W0002` (that lint fires). A `// expect: line` comment runs the fence in the interpreter and compares stdout.
```` ```sh,verify ```` fences run in a temp dir with `wj` on PATH: `$ cmd` lines are commands, other lines must appear in the output, in order.
Each `$ cmd` runs on its own (`cd dir && cmd` to run elsewhere). In the output the fence's temp dir reads as `<fence>`, with `/`
separators under it on every OS (`/tmp/.tmpAb12/notes.txt` and `C:\…\Temp\.tmpAb12\notes.txt` both read `<fence>/notes.txt`);
other paths and backslashes are compared as printed. Git Bash's path rewriting of arguments is off, so a fence passes the text it shows.

Documents listed under `[verify] required` in `docs/docs-truth.toml` (the README quickstart) must run every shell fence that
invokes `wj` as `sh,verify` (or mark it `ignore`). A `$ cmd <<'EOF'` here-document creates the input files of a fence.
CI runs them with the freshly built `wj` (`WJ_BIN`, job `docs-truth`).

### Proposals
A document whose front matter says `status: proposal` describes the future. Its `wj` commands/flags, error codes and Windjammer fences are not
checked against the compiler (they name things that do not exist yet) but it must carry a banner within 12 lines of the front matter:
`> **Proposal: not implemented.** ...`. Everything under `docs/proposals/` must declare a status. A proposal that ships becomes
`accepted`/`current` and its fences and commands are checked like any other document.

## 3b. Grammar and interpreter registry
* `docs/windjammer.ebnf` is cross-checked against the real lexer and parser (`tools/docs_truth/ebnf.rs`): every quoted terminal lexes as one token,
  every lexer keyword appears (or is listed with a reason under `[ebnf] unlisted_keywords`), and sentences derived from the grammar (every alternative of every
  production) are parsed by the real parser. Known disagreements are `[ebnf] divergences`, `"production#alt" = reason`; an entry the parser now accepts fails.
* `src/interpreter/features.rs` lists what the interpreter supports and rejects, each with a probe program that `tests/interpreter_features_test.rs` runs.
  `docs/INTERPRETER.md` is generated from it (`interpreter_supported`, `interpreter_unsupported` regions).
* `docs/errors/errors.md` is the output of `wj docs -f markdown` and a registered published file; its order is sorted so two runs are identical.
* `examples/EXAMPLES.toml` assigns every example and project template (`templates/`) a mode (`run`, `test`, `check`); `tests/examples_gate_test.rs` fails on an unlisted example.

## 4. Claims
Never type a statistic. Aggregate counts are bounds: write `<!-- wj:claim key=conformance.programs op=>= value=150 -->more than 150<!-- /wj:claim -->` (`>=` floors for good counts, `<=` ceilings for unsupported or failing ones; the text must state the bound; the `bounds` check fails when the measured count is outside it, so unrelated PRs never make it stale). Exact numbers come from `wj-docs gen --out`. Single-source values still use `<!-- wj:gen name=metric key=... -->`. Computed keys are in `target/docs-gen/metrics.json`;
numbers that need a CI run go in `docs/generated/measured.json` as `{"key": {"value": .., "commit": .., "command": ..}}`
written by the CI job that measured them. The lint flags `<N> tests|programs|keywords|intrinsics|subcommands|error codes|lint rules`
and `N / M` ratios on conformance/test lines.

## 5. References
Checked in every `.md`: relative links and `#anchors`, backticked `src/...`-style paths, `ADR-NNNN`, `WJ####`/`W####` codes,
`wj <subcommand> --flag` (against the real clap tree), and rule ids. Rule-id namespaces are pluggable in
`docs/docs-truth.toml` (`[[rule_ids]] prefix = "SPEC-"`, `defs = "docs/spec/**/*.md"`); inactive until the defining files exist.
A line saying something "does not exist" / "removed" is exempt from the `wj` command check.

## 6. Freshness
ADRs and design docs (`[freshness] tracked`) carry front matter `status:` and `last_verified: <commit>`.
`wj-docs stamp FILE` sets it to HEAD. A warning appears when the code paths a doc references changed by more than
`changed_lines` since that commit. Malformed metadata fails. With `[freshness] require = true` (set) missing front matter or `last_verified` fails too; an old
`last_verified` only warns. An ADR's front matter `status` must equal its `- **Status:**` line.

## 7. The book (`docs/book`)
The Windjammer Book is an mdBook (`docs/book/book.toml`, pages under `docs/book/src/`, order in `SUMMARY.md`). Its checks live in
`tools/docs_truth/book.rs` and `tests/book_test.rs`; the sample runner is `scripts/book/book_samples.wj` (interpreted Windjammer).
* Every ```` ```wj ```` fence is a whole program with a `fn main`. Lines starting with `~` are part of the program but hidden in the
  rendered page. `// expect: line` comments are the expected stdout. The runner runs each program interpreted and compiled and requires
  the two outputs to agree. `wj,test` fences run with `wj test --interpret`. `sh,verify` fences run like everywhere else.
* `wj,ignore` needs a `<!-- ignore: reason -->` line above it and is counted: `[book] max_ignored` in `docs/docs-truth.toml` may only
  shrink, as may `max_drafts` (unwritten chapters, written `[Title]()` in SUMMARY) and `max_uncovered_promises`.
* Every id in `docs/promises.toml` must be mentioned by a page: a command by `wj NAME`, a flag by `--flag`, a code by its number, a feature by
  a `<!-- promise: feature ID -->` comment on the page that teaches it. `wj-docs book-uncovered` lists what is missing.
* Pages under `docs/book/src/reference/` are generated (CLI, CLI guarantees from `promises.toml`, keywords, diagnostic codes, targets,
  standard library from `std/**/*.wj`, grammar from the parser-checked `docs/spec/grammar.ebnf`); built by `wj-docs build` (`scripts/docs_gen.sh`).
* Counts in prose are bounds, `<!-- wj:claim key=book.examples op=>= value=130 -->more than 130<!-- /wj:claim -->` (keys `book.pages`, `book.drafts`, `book.examples`,
  `book.examples_ignored`, `book.promises_uncovered`), never typed numbers.
* Links to repository files use `https://github.com/jeffreyfriedman/windjammer/blob/main/<path>` and are checked against the tree.
* A ```` ```rust,generated ```` (or ```` ```go,run ````, ```` ```ts,run ````) fence right after a program is a companion: the runner compares the
  Rust with `wj build --no-cargo` output (whitespace-insensitive, contiguous) and runs the Go and TypeScript and compares their output.
  When codegen changes, `wj-docs book-regen [--wj PATH]` rewrites every `rust,generated` fence from real output and prints the diff;
  it builds everything first and refuses to write anything if a program does not build.
* `wj-docs book-extract DIR` writes the samples; `wj run --interpret scripts/book/book_samples.wj -- DIR $(which wj) SCRATCH [--compiled]` runs them.
* CI builds and deploys the site (`.github/workflows/book.yml`); locally, `mdbook build docs/book` writes `target/book`.

## Ratchets and exclusions
`docs/docs-truth.toml`: `[[exclude]]` entries need a reason; `[baseline.fences|links|claims]` hold per-file counts of
pre-existing problems. A file may not exceed its baseline; `scripts/docs_gen.sh --update-baseline` lowers it and refuses to raise or add one. Fix, do not raise.

## Live example
The conformance corpus has <!-- wj:claim key=conformance.programs op=>= value=150 -->more than 150<!-- /wj:claim --> programs (a claim region: the gate checks the bound against the measured count, so it never goes stale).
