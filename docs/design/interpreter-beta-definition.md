---
status: current
last_verified: 9970a6785050
---
# Interpreter beta: the definition

"When is the interpreter finished?" has a measured answer: the interpreter is at beta when every row of criterion 10
("Interpreter beta") on the [release scorecard](../RELEASE_SCORECARD.md) is GREEN at the same head. Each row is one
number with a fixed GREEN threshold. No threshold here is looser than the owner's written bar. Where the owner has not
written a number, the row either reuses an existing scorecard rule (and says so) or shows MISSING with "target not set by
owner".

The rows are produced by `scripts/wj/release_scorecard.wj`, the same tool as the rest of the release scorecard.
`-- --beta` prints only these rows and exits non-zero unless all of them are GREEN. `-- --selftest` proves that every
row can turn RED, GREEN, STALE and MISSING. [interpreter-primary-readiness.md](interpreter-primary-readiness.md) stays
the bar for "interpreted-first development". This page is the stricter bar for calling the interpreter finished.

## The owner's bar

The rows restate these written requirements as numbers:

* (a) no compiler bugs, (b) convergence, (c) heuristic elimination, (d) the interpreter beats Node and Python across
  the board, and (e) it is competitive with Rust on cost and correctness;
* switch-on qualification for `--jit-inline-step` and `--for-mut-lower`. That means the full suite passes with the
  switch on, the walker matches on the ecosystem, game and tool kernels, and no timing regresses. A qualified switch is
  on by default;
* the roadmap milestones: M3 "heuristics at 0", M4 "0 pairs above 0.9x" against Node and 0 f32 rows slower than
  python3, and M5 "agent cost ratio at most 1.0, fix coverage at least 0.8, 0 open friction events" against Rust.

Heuristic elimination (c) is judged at 0 in two places: `ib_heuristic_surface` below for `src/interpreter`, and the
whole-repository `heuristic_surface` row of criterion 1, which is GREEN only at 0 sites (M3), so it shows RED until the
allow-list is empty.

## Rows

Rows marked "at least" are GREEN at or above the threshold. Every other row counts something bad, so smaller is better
and GREEN means the count is at or below the threshold.

| Row | Measures | GREEN | Source | Freshness |
|---|---|---|---|---|
| `ib_conformance_failing` | interpreter rows of the conformance and spec corpora that do not pass | 0 | `tests/conformance/backend_results.tsv` (written by `scripts/wj/target_tiers.wj`) | committed file, STALE 14 days after its last commit |
| `ib_correctness_bugs` | open tracker items labeled `interp-correctness` | 0 | the task tracker's own `list --label interp-correctness --json`, run in the `WJ_TASKS` checkout | read live; MISSING without `WJ_TASKS` |
| `ib_bug_issues_open` | open issues labeled `bug` on the compiler repository, every area | 0 | `gh issue list --label bug --state open` on the repository `WJ_BUG_REPO` names (`WJ_GH` picks the `gh`) | read live; MISSING without `WJ_BUG_REPO` |
| `ib_parity_divergences` | interpreted vs compiled divergences recorded in the drift ledger | 0 | `tests/drift_corpus/known_divergences.txt` | static, read at the head |
| `ib_test_linux`, `ib_test_macos`, `ib_test_windows` | failing tests of `wj test --interpret` on the full repository suite, per OS | 0 each | `interp-test-<os>.json` results files | 8 days |
| `ib_node_rows_lost` | Node bench rows where the interpreter's CPU is above 0.9x Node's: the start-up row plus every kernel at every size (1x, 10x, 100x) | 0 | `bench/interp/compare-node.json` and `scaling-node.json` | committed files, STALE 14 days after the older one's last commit |
| `ib_cost_vs_rust` | pilot-7 agent cost per task, Windjammer over Rust | at most 1.0 | `pilot7.json` results file (the same keys as `agent_cost_ratio`) | 8 days |
| `ib_pass_rate` | pilot-7 Windjammer pass rate | at least 0.9 | `pilot7.json` results file (`wj_pass_rate`, the same key as `agent_pass_rate`) | 8 days |
| `ib_fix_coverage` | share of error codes seen that carry a machine fix | at least 0.8 | `docs/generated/measured.json` (`cost.diag.fix_coverage`) | committed file, STALE 14 days after its last commit |
| `ib_friction_open` | open agent-friction events | 0 | `docs/generated/measured.json` (`cost.friction.events_open`) | committed file, STALE 14 days after its last commit |
| `ib_f32_vs_python3` | f32 kernel x size pairs (nbodyf32 and ecsf32 at 1x, 10x, 100x) where the interpreter's steady time is above python3's | 0 | `bench/interp/scaling-node.json` (the rule of `interp_f32_vs_python3`) | committed file, STALE 14 days after its last commit |
| `ib_compute_vs_rust` | compute kernels after warmup: interpreted speed as a share of compiled Rust (Rust time over interpreter time) | at least 0.50 | `interp-vs-rust.json` results file (`compute_rust_s` over `compute_interp_s`) | 8 days |
| `ib_io_vs_rust` | library and I/O-heavy workloads: the same share | at least 0.80 | `interp-vs-rust.json` results file (`io_rust_s` over `io_interp_s`) | 8 days |
| `ib_switches_off` | of `--for-mut-lower` and `--jit-inline-step`, how many are not on by default | 0 | the clap declarations in `src/interpreter/runner.rs` (`default_value = "true"`) | static |
| `ib_switch_parity` | ecosystem, game and tool kernels where the walker and the engine with both switches on disagree | 0 | `interp-switch-qual.json` results file (`parity_ecosystem` + `parity_game` + `parity_tool`) | 8 days |
| `ib_switch_timing` | kernels slower with the switches on than off | 0 | `interp-switch-qual.json` results file (`timing_regressions`) | 8 days |
| `ib_heuristic_surface` | heuristic sites in `src/interpreter`, counted by the same scan as the compiler's surface | 0 | `interp-heuristics.json` results file | 8 days |
| `ib_resume_stages_open` | inline-resume stages C0 to C3 not merged | 0 | the artifact each stage adds, at the head (below) | static |
| `ib_dogfood_ecosystem`, `ib_dogfood_game`, `ib_dogfood_tool` | failing tests when the ecosystem, the flagship game and the dogfood editor tool run their suites with `wj test --interpret` | 0 each | `interp-dogfood.json` results file | 8 days |

The AMBER bands, which are not part of the bar, are in the generated definition table on the scorecard page. The
results-file keys are in [results/README.md](../../results/README.md).

### Competitive with Rust

The Rust thresholds the owner has written are roadmap M5's: agent cost ratio at most 1.0 (`ib_cost_vs_rust`), fix
coverage at least 0.8 (`ib_fix_coverage`) and 0 open friction events (`ib_friction_open`). M5 writes no number for the
pilot pass rate, so `ib_pass_rate` reuses the scorecard's `agent_pass_rate` rule (at least 0.9).

Interpreted speed against compiled Rust has two beta rows, both measured as a share of Rust speed (Rust time over
interpreter time, higher is better):

* `ib_compute_vs_rust`, compute kernels after warmup: GREEN at 0.50 or more. Owner, 2026-12-22: the compute beta gate is
  "at least 50% of Rust after warmup", with "never slower than Node" kept (the Node rows above). The tiered JIT is inside
  beta and is the last beta item. 80% of Rust on compute is a stretch for after beta; it is not a row.
* `ib_io_vs_rust`, library and I/O-heavy workloads: GREEN at 0.80 or more. Owner, 2026-12-14: beta library and I/O
  speed is at least 80% of compiled Rust (recorded 2026-12-14, restated 2026-12-22).

The owner's bar is the GREEN threshold only. The AMBER bands, 0.40 for compute and 0.70 for library and I/O, are ours:
they mark "within reach" on the page and are not part of the bar. The constants are `COMPUTE_VS_RUST_*` and
`IO_VS_RUST_*` in the script. The measurement is `scripts/wj/interp_vs_rust.wj` (tracker t-c2be93, thresholds t-d3282e);
its kernel-to-class table is `workloads()`, and the file's keys are in [results/README.md](../../results/README.md).
`--selftest` gives each row RED, GREEN, STALE and MISSING fixtures, plants a value under the bar (RED), and checks that a
file with only the old two totals, or an invalid or smoke run, never reads GREEN.

The harness's own `--check-ladder` and `--replay` verdicts still judge compute at 10% (its old ladder); moving them to 50%
is open work in t-c2be93. The scorecard rows above are the beta gate.

### Bugs

Open bugs come from two places. `ib_correctness_bugs` counts tracker items labeled `interp-correctness`. The tracker's
filing rule gives every interpreter-correctness bug that label, and the scorecard reads the count through the tracker's
own command. A missing label cannot be detected from the outside without guessing from titles, so `ib_bug_issues_open`
does not depend on labels by area. It counts every open GitHub issue labeled `bug` on the compiler repository. The
interpreter shares the front end, so any open compiler bug blocks the interpreter beta.

### Switch qualification

The full-suite part is the three `ib_test_<os>` rows. The flow that writes `interp-switch-qual.json` runs the ecosystem,
game and tool kernels twice, once with the walker and once with both switches on. It records the disagreements per
kernel set and the kernels whose time regressed. Until that file exists, both rows show MISSING.

### Resume stages

The stages are planned in the inline-resume stage-3 design (branch `interp-resume-stage3-design`). A stage counts as
merged when the artifact it adds is at the head:

| Stage | Artifact |
|---|---|
| C0 | the probe baselines `bench/interp/probes/base.tsv` and `bench/interp/probes/stage1-ir.tsv` |
| C1 | the `paramcheck` counter in `src/interpreter` |
| C2 | the parity program `step_inline_place_poison.wj` in `tests/engine_parity/` |
| C3 | the debug mutant hook `mutant("inlplacenone")` under `src/interpreter/resolved/jit` |

Each artifact is looked for only at its own path, never under `tests/fixtures/`, so the scorecard's fixtures cannot mark a stage
merged. `--selftest` checks this: a repository holding only the fixtures shows all four stages open. When a stage lands
under a different artifact, update this table and the scorecard together. `--selftest` removes each artifact from the
green fixture in turn and checks that exactly that stage opens.

The C0 to C3 rows, `ib_parity_divergences` and `ib_switches_off` are computed from the checkout alone, read live each
time `--write` generates the page. `--check` verifies the page's structure, evidence references and age, not its
counts: the definition region matches the script, the JSON holds exactly the script's rows with their thresholds and
sources, each stored status agrees with its stored value, each state is one of ok, stale, missing or unset, the
latest-run region renders from the JSON, a row measured from one named file still finds that file, and the page was
generated no more than 14 days ago (`COMMITTED_MAX_AGE`, the same STALE rule the rows use). Other changes
legitimately move these counts (a fixed divergence, a merged stage), so a count that differs from the head is not a
`--check` failure. What triggers `--write` is the age gate: once the page is more than 14 days old `--check` fails
until `--write` regenerates it from the head, so the live counts it shows are never older than that. `--selftest`
proves each part: a count change alone and a 13-day-old page pass `--check`, and a dropped row, a changed source, a
hand-edited definition, a vanished evidence file or a 15-day-old page fail it.

## Reading a row

* GREEN: the target is met.
* AMBER: within reach.
* RED: not yet.
* STALE: the measurement is older than its limit, so it is not a value. Re-measure it.
* MISSING: nobody has measured it yet. The page says which file or variable would supply it. A bench row is also MISSING when any expected kernel x size pair (the 6 f32 pairs; every Node kernel at 1x, 10x and 100x) lacks a positive time on either side, and the page names the pair. An OS test row is MISSING when its suite reports `total` 0: a run that ran nothing is not green.

STALE and MISSING are never green. The interpreter is at beta only when every row is GREEN in one run.
