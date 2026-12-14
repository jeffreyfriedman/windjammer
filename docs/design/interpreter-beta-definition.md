---
status: current
last_verified: 8a293ea6195b
---
# Interpreter beta: the definition

"When is the interpreter finished?" has a measured answer: the interpreter is at beta when every row of criterion 10
("Interpreter beta") on the [release scorecard](../RELEASE_SCORECARD.md) is GREEN at the same head. Each row is one
number with a fixed GREEN threshold. No threshold here is looser than the owner's written bar, and where the owner has
not written one the row says so instead of inventing one.

The rows are produced by `scripts/wj/release_scorecard.wj`, the same tool as the rest of the release scorecard.
`-- --beta` prints only these rows and exits non-zero unless all of them are GREEN. `-- --selftest` proves that every
row can turn RED, GREEN, STALE and MISSING. [interpreter-primary-readiness.md](interpreter-primary-readiness.md) stays
the bar for "interpreted-first development". This page is the stricter bar for calling the interpreter finished.

## The owner's bar

The rows restate these written requirements as numbers:

* (a) no compiler bugs, (b) convergence, (c) heuristic elimination, (d) the interpreter beats Node across the board,
  and (e) it is competitive with Rust on cost and correctness;
* switch-on qualification for `--jit-inline-step` and `--for-mut-lower`. That means the full suite passes with the
  switch on, the walker matches on the dogfood kernels, and no timing regresses. A qualified switch is on by default;
* the interpreter roadmap milestones "0 pairs above 0.9x" against Node and "agent cost ratio at most 1.0" against
  Rust.

## Rows

All rows count something bad, so smaller is better and GREEN means the count is at or below the threshold.

| Row | Measures | GREEN | Source | Freshness |
|---|---|---|---|---|
| `ib_conformance_failing` | interpreter rows of the conformance and spec corpora that do not pass | 0 | `tests/conformance/backend_results.tsv` (written by `scripts/wj/target_tiers.wj`) | committed file, STALE 14 days after its last commit |
| `ib_correctness_bugs` | open tracker items labeled `interp-correctness` | 0 | the task tracker's own `list --label interp-correctness --json`, run in the `WJ_TASKS` checkout | read live; MISSING without `WJ_TASKS` |
| `ib_parity_divergences` | interpreted vs compiled divergences recorded in the drift ledger | 0 | `tests/drift_corpus/known_divergences.txt` | static, read at the head |
| `ib_test_linux`, `ib_test_macos`, `ib_test_windows` | failing tests of `wj test --interpret` on the full repository suite, per OS | 0 each | `interp-test-<os>.json` results files | 8 days |
| `ib_node_rows_lost` | Node bench rows where the interpreter's CPU is above 0.9x Node's: the start-up row plus every kernel at every size (1x, 10x, 100x) | 0 | `bench/interp/compare-node.json` and `scaling-node.json` | committed files, STALE 14 days after the older one's last commit |
| `ib_cost_vs_rust` | pilot-7 agent cost per task, Windjammer over Rust | at most 1.0 | `pilot7.json` results file (the same keys as `agent_cost_ratio`) | 8 days |
| `ib_switches_off` | of `--for-mut-lower` and `--jit-inline-step`, how many are not on by default | 0 | the clap declarations in `src/interpreter/runner.rs` (`default_value = "true"`) | static |
| `ib_heuristic_surface` | heuristic sites in `src/interpreter`, counted by the same scan as the compiler's surface | 0 | `interp-heuristics.json` results file | 8 days |
| `ib_resume_stages_open` | inline-resume stages C0 to C3 not merged | 0 | the artifact each stage adds, at the head (below) | static |
| `ib_dogfood_ecosystem`, `ib_dogfood_game`, `ib_dogfood_tool` | failing tests when the ecosystem, the flagship game and the dogfood editor tool run their suites with `wj test --interpret` | 0 each | `interp-dogfood.json` results file | 8 days |

The AMBER bands, which are not part of the bar, are in the generated definition table on the scorecard page. The
results-file keys are in [results/README.md](../../results/README.md).

### Performance against Rust

The only Rust threshold the owner has written is the agent cost ratio, so `ib_cost_vs_rust` uses it. No runtime
threshold against Rust (interpreted CPU over compiled Rust CPU) is written anywhere, so this page does not invent one.
Adding such a row needs an owner decision. Until then, "competitive with Rust" on runtime is not part of the measured
bar.

### Resume stages

The stages are planned in the inline-resume stage-3 design (branch `interp-resume-stage3-design`). A stage counts as
merged when the artifact it adds is at the head:

| Stage | Artifact |
|---|---|
| C0 | the probe baselines `bench/interp/probes/base.tsv` and `bench/interp/probes/stage1-ir.tsv` |
| C1 | the `paramcheck` counter in `src/interpreter` |
| C2 | the parity program `step_inline_place_poison.wj` in `tests/engine_parity/` |
| C3 | the mutant `inlplacenone` in `src/interpreter` or `tests` |

When a stage lands under a different artifact, update this table and the scorecard together. `--selftest` removes each
artifact from the green fixture in turn and checks that exactly that stage opens.

## Reading a row

* GREEN: the target is met.
* AMBER: within reach.
* RED: not yet.
* STALE: the measurement is older than its limit, so it is not a value. Re-measure it.
* MISSING: nobody has measured it yet. The page says which file or variable would supply it.

STALE and MISSING are never green. The interpreter is at beta only when every row is GREEN in one run.
