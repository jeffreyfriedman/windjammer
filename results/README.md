# Results files

Machine-readable results that the release scorecard (`scripts/wj/release_scorecard.wj`, page `docs/RELEASE_SCORECARD.md`)
reads for criteria that need a build or a quiet machine. The scorecard never builds or times anything itself.

Only this README is tracked; `results/*.json` is local output (ignored by git), written by the **PC verification flow**
(the quiet machine that builds the integration head) after each weekly run and copied beside the checkout the scorecard
runs in. A file that is absent shows **MISSING** on the scorecard; one older than the age limit (8 days by default,
`--max-age`) shows **STALE**. Neither counts as green.

## Format

```json
{
  "schema": 1,
  "producer": "pc-flow build-meter",
  "generated_epoch": 1794500000,
  "commit": "f0ae7eaf1686",
  "values": { "n50_rss_mb": 410, "n200_rss_mb": 1630 }
}
```

`schema` (always 1; a file with another version shows MISSING), `generated_epoch` (Unix seconds, required) and `commit`
(the head measured) are top level; `values` is a flat object of numbers. `--selftest` checks every fixture file against
this shape (`schema_problems` in the script). Write the file atomically (temp file, then rename) and only after the measurement finished: a partial run must
leave the previous file in place, not a half-filled one.

## Who writes which file

All files are written by the PC verification flow. Key names are the contract.

| File | Keys | Measured by |
|---|---|---|
| `suite.json` | `new_failures` (failures not in `.config/known-test-failures.txt`), `known_failures_seen`, `total`; `commit` = the head tested | the full `cargo test --release --test all` run on the integration head (`generated_epoch` = when it finished) |
| `explain-counts.json` | `d_width_owners` (live count of `wj explain-ownership` findings over the convergence corpus) | the convergence gate |
| `build-meter.json` | `n50_rss_mb`, `n100_rss_mb`, `n200_rss_mb`, `n50_wall_s`, `n100_wall_s`, `n200_wall_s` | the synthetic library-build meter at N=50/100/200 |
| `engine-transpile.json` | `peak_rss_mb`, `wall_s` | the flagship engine library transpile |
| `pilot7.json` | `wj_cost_per_task_usd`, `rust_cost_per_task_usd`, `wj_pass_rate`, `reference_total`, `reference_verified`; optional `cost_per_task.<model>.<arm>` | the pilot-7 report and `wj run --verify` over the nine reference solutions |
| `targets.json` | `engine_native_build_errors`, `web_stage` (0a = 0, then 1, 2, ...), `playground_parity_failures`; top-level string `web_plan` = path of the web-target plan document the stage was counted from, relative to the project that owns it | the flagship engine native build, its web-target plan checkboxes, the playground sample parity run |
| `ecosystem.json` | `sweep_total`, `sweep_pass`; `packages`, `packages_without_tests` (used when no ecosystem checkout is visible to the scorecard) | the ecosystem test sweep |
| `docs.json` | `stale_or_hand_typed_numbers` (docs-truth claim violations), `orphan_tests` (`check_orphan_tests.wj`) | `scripts/docs_gen.sh --verify` and the orphan check |
| `fmt.json` | `failing_files` | `cargo fmt --check` |
| `interp-test-linux.json`, `interp-test-macos.json`, `interp-test-windows.json` | `wj run --interpret scripts/wj/interp_results.wj -- test` (runs `wj test --interpret` over the whole repository; add `--os linux\|macos\|windows` to name the file, default is the host OS); writes `interp-test-<os>.json` (`total`, `failing`) through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM` (packages of `scripts/wj/wj.toml`), `WJ_BIN` (the `wj` for the nested test run, default `wj` on PATH) | the OS of the lane: Linux and macOS lanes, the Windows PC for `windows`; not timed, a loaded machine is fine | producer: this PR |
| `interp-heuristics.json` | `wj run --interpret scripts/wj/interp_results.wj -- heuristics`; writes `sites` through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM` | any OS; not timed | producer: this PR |
| `interp-dogfood.json` | `wj run --interpret scripts/wj/interp_results.wj -- dogfood`; runs `wj test --interpret` in each of the three suites and writes `ecosystem_failing`, `game_failing`, `tool_failing` through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM`, `WJ_GAME`, `WJ_TOOL` (checkouts of the flagship game and the editor tool; siblings of the repository are found when unset), `WJ_BIN`. A suite whose checkout is not found makes the run exit non-zero and write nothing | any OS; not timed | producer: this PR |
| `interp-switch-qual.json` | `wj run --interpret scripts/wj/interp_results.wj -- switch-qual`; runs each kernel with the walker and with the switched-on engine, compares output (parity) and CPU time (regressions), and writes `parity_ecosystem`, `parity_game`, `parity_tool`, `timing_regressions` through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM`, `WJ_GAME`, `WJ_TOOL`, `WJ_BIN` | **quiet machine** (it is timed); any OS | producer: this PR |
| `interp-vs-rust.json` | `wj run --interpret scripts/wj/interp_results.wj -- vs-rust --interp-s N --rust-s M` (records the two totals the benchmark harness measured; it never times anything itself); writes `interp_total_s`, `rust_total_s` through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM` | **quiet machine** for the harness runs that produce N and M, with compiled Rust available | producer: this PR (writer); the harness is t-c2be93 |

## Produce with

Every file is written with one command, `scripts/wj/results_write.wj`, so the shape (schema 1, `generated_epoch`, `commit`,
atomic rename, refusal of a non-number) is the same everywhere. Run it from the repository root; it needs `WJ_ECOSYSTEM`
(its packages come from the ecosystem checkout) and any `wj` on PATH:

```
export WJ_ECOSYSTEM=/path/to/windjammer-ecosystem
wj run --interpret scripts/wj/results_write.wj -- <file stem> [--out DIR] [--commit SHA] key=number ... [top:key=text]
# e.g.  wj run --interpret scripts/wj/results_write.wj -- suite new_failures=0 known_failures_seen=67 total=9000
```

A non-number, an unknown flag or a missing name exits 2 and leaves the old file untouched. The measure step comes first;
run the write step only when it finished. "Producer" says what exists today: a script that prints the numbers, or "none
yet" (the measure column is then the command whose output the flow reads by hand, and the PR that adds a script for it
changes this table).

| File | Measure (from the repository root) | OS / needs | Producer |
|---|---|---|---|
| `suite.json` | `~/src/wj-wt/bin/slot2.sh run -- cargo test --release --test all` on the integration head; `new_failures` = failing tests not in `.config/known-test-failures.txt`, `known_failures_seen` = those that are, `total` = tests run | any OS; a quiet machine, one whole suite at a time | none yet |
| `explain-counts.json` | `wj explain-ownership` over the convergence corpus (`docs/design/ownership-decided-once.md`); `d_width_owners` = findings | any OS; needs a built `wj` | none yet |
| `build-meter.json` | synthetic library builds at N=50/100/200 under `/usr/bin/time -l` (macOS) or `-v` (GNU), the way `scripts/wj/build_ceiling_gate.wj` measures one build (`wj run --allow process --allow 'fs.read=**' --allow 'fs.write=**' scripts/wj/build_ceiling_gate.wj <wj-binary>`) | macOS or Linux; a quiet machine | none yet (the gate measures one build, not the N series) |
| `engine-transpile.json` | `wj build --no-cargo` of the flagship engine library under `/usr/bin/time -l`/`-v`; `peak_rss_mb`, `wall_s` | macOS or Linux; needs the engine checkout | none yet |
| `pilot7.json` | the pilot-7 report (`bench/agent-dx`, `scripts/readiness/pilot.py`) and `wj run --verify` over the nine reference solutions | any OS; the report needs recorded trials | none yet |
| `targets.json` | flagship engine native build error count, the web-target plan stage, the playground sample parity run; `top:web_plan=<path>` | the engine checkout; native build on the PC | none yet |
| `ecosystem.json` | `wj run --allow process --allow fs.read --allow fs.write --allow env.read "$WJ_ECOSYSTEM/scripts/health_sweep.wj" <wj-binary> <logdir> interp`; `sweep_total` = rows, `sweep_pass` = rows with status PASS | any OS; needs the ecosystem checkout | the sweep prints the rows; counting them is by hand |
| `docs.json` | `scripts/docs_gen.sh --verify` (docs-truth claim violations) and `wj run --interpret scripts/wj/check_orphan_tests.wj` (files it lists) | any OS; builds `wj-docs` | the two checks exist; the JSON is written by hand |
| `fmt.json` | `cargo fmt --check` (count the files it reports) | any OS | none yet |
| `interp-test-linux.json`, `interp-test-macos.json`, `interp-test-windows.json` | `wj run --interpret scripts/wj/interp_results.wj -- test` (runs `wj test --interpret` over the whole repository; add `--os linux\|macos\|windows` to name the file, default is the host OS); writes `interp-test-<os>.json` (`total`, `failing`) through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM` (packages of `scripts/wj/wj.toml`), `WJ_BIN` (the `wj` for the nested test run, default `wj` on PATH) | the OS of the lane: Linux and macOS lanes, the Windows PC for `windows`; not timed, a loaded machine is fine | producer: this PR |
| `interp-heuristics.json` | `wj run --interpret scripts/wj/interp_results.wj -- heuristics`; writes `sites` through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM` | any OS; not timed | producer: this PR |
| `interp-dogfood.json` | `wj run --interpret scripts/wj/interp_results.wj -- dogfood`; runs `wj test --interpret` in each of the three suites and writes `ecosystem_failing`, `game_failing`, `tool_failing` through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM`, `WJ_GAME`, `WJ_TOOL` (checkouts of the flagship game and the editor tool; siblings of the repository are found when unset), `WJ_BIN`. A suite whose checkout is not found makes the run exit non-zero and write nothing | any OS; not timed | producer: this PR |
| `interp-switch-qual.json` | `wj run --interpret scripts/wj/interp_results.wj -- switch-qual`; runs each kernel with the walker and with the switched-on engine, compares output (parity) and CPU time (regressions), and writes `parity_ecosystem`, `parity_game`, `parity_tool`, `timing_regressions` through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM`, `WJ_GAME`, `WJ_TOOL`, `WJ_BIN` | **quiet machine** (it is timed); any OS | producer: this PR |
| `interp-vs-rust.json` | `wj run --interpret scripts/wj/interp_results.wj -- vs-rust --interp-s N --rust-s M` (records the two totals the benchmark harness measured; it never times anything itself); writes `interp_total_s`, `rust_total_s` through `scripts/wj/results_write.wj`. Env: `WJ_ECOSYSTEM` | **quiet machine** for the harness runs that produce N and M, with compiled Rust available | producer: this PR (writer); the harness is t-c2be93 |

Names that mention the flagship engine stay generic in this public repository; the flow knows which private project they
map to. The scorecard row for the web stage ends with `plan: <web_plan>`, so a reader finds the plan document without this
repository naming the project.

## Running the scorecard

```
export WJ_ECOSYSTEM=/path/to/windjammer-ecosystem   # packages of scripts/wj/wj.toml, and the live ecosystem counts
wj run --interpret --allow "fs.read=$WJ_ECOSYSTEM/**" scripts/wj/release_scorecard.wj -- --write
wj run --interpret --allow "fs.read=$WJ_ECOSYSTEM/**" scripts/wj/release_scorecard.wj -- --check      # CI: the committed page and JSON match the script's definition and each other: structure, evidence references and page age (fails once the page is over 14 days old: run --write), never live counts (reads no results)
wj run --interpret scripts/wj/release_scorecard.wj -- --selftest   # fixtures: every criterion turns RED, GREEN, STALE, MISSING; results files follow the schema
```

The interpreter beta rows (criterion 10, defined in `docs/design/interpreter-beta-definition.md`) also read
`pilot7.json`. Their open interpreter-correctness count comes from the task tracker itself: set `WJ_TASKS` to a tracker
checkout (the directory that holds the tracker script `tasks.wj` in its tools/tasks folder) and add `--allow "fs.read=$WJ_TASKS/**"`; `WJ_BIN` picks the `wj`
that runs it. Without `WJ_TASKS` the row shows MISSING. The open GitHub `bug` issue count is read live with `gh issue list`: set `WJ_BUG_REPO` to
the compiler repository (`owner/name`); `WJ_GH` picks the `gh`. Without `WJ_BUG_REPO` that row shows MISSING.

Sibling public repos (`WJ_ECOSYSTEM`, `WJ_UI`, or checkouts/symlinks `windjammer-ecosystem/` and `windjammer-ui/` at the
repository root) are included in the governance-file count when visible.
