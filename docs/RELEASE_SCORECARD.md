# Release scorecard

The answer to "is it ready?" is a table of numbers, each against a fixed threshold, produced by
`scripts/wj/release_scorecard.wj`. Nothing on this page is typed by hand: the definition and the latest run are
generated regions (`wj run scripts/wj/release_scorecard.wj -- --write`, run by the weekly routine and the merge train,
which then run `-- --check-committed` to prove the page matches the script and `docs/generated/release_scorecard.json`).
PRs never regenerate it: their gate, `-- --check`, checks a fresh render.

GREEN means the target is met, AMBER means within reach, RED means not yet. Criteria that need a build or a quiet machine
read `results/*.json` files written by the verification flow (see `results/README.md`); an absent file shows MISSING and
a file older than the age limit shows STALE. Neither is green. The weekly routine is in `docs/ROUTINES.md`.

## Definition

<!-- scorecard:begin definition -->
| # | Criterion | Rule | Unit | Source |
|---|---|---|---|---|
| 1 | `known_test_failures`: Known failing tests (ledger lines) | green <= 0, amber <= 40 | tests | file .config/known-test-failures.txt |
| 1 | `drift_ledger`: Interpreter/compiled drift ledger lines | green <= 0, amber <= 20 | lines | file tests/drift_corpus/known_divergences.txt |
| 1 | `rustc_rejects`: Golden programs rustc rejects | green <= 0, amber <= 25 | programs | file tests/golden/rustc_rejects.txt |
| 1 | `friction_events_open`: Open agent-friction events | green <= 0, amber <= 5 | events | file docs/generated/measured.json |
| 1 | `friction_over_ratchet`: Agent-cost measures worse than their ratchet | green <= 0, amber <= 0 | measures | file bench/agent-dx/friction/ratchet.json |
| 1 | `width_owners`: D-WIDTH-OWNERS findings (recorded baseline) | green <= 0, amber <= 20 | findings | file tests/golden/explain_counts.txt |
| 1 | `width_owners_over_ratchet`: D-WIDTH-OWNERS live count above its ratchet | green <= 0, amber <= 0 | findings | results explain-counts.json |
| 1 | `ir_opaque_exprs`: Conformance-corpus expressions without a static type in the typed IR (recorded baseline) | green <= 0, amber <= 50 | expressions | file tests/golden/ir_opaque_exprs.txt |
| 1 | `heuristic_surface`: Heuristic surface (name matches, arm names, fallback/legacy) | green <= 0, amber <= 0 | sites | file docs/heuristic-allowlist.toml |
| 1 | `heuristic_published_gap`: Heuristic total published in the burn-down differs from the allow-list | green <= 0, amber <= 0 | sites | file docs/spec/convergence-burndown.md |
| 1 | `ownership_conflicts`: Ownership design-conflict tests ledgered (open) | green <= 0, amber <= 10 | tests | file docs/spec/convergence-burndown.md |
| 2 | `interp_r2`: R2 no silent divergence | green >= 100, amber >= 90 | percent | file docs/generated/interp_readiness.json |
| 2 | `interp_r4`: R4 fast enough | green >= 100, amber >= 90 | percent | file docs/generated/interp_readiness.json |
| 2 | `interp_r5`: R5 diagnostics agree | green >= 100, amber >= 90 | percent | file docs/generated/interp_readiness.json |
| 2 | `interp_r7`: R7 stability over the last 20 commits | green >= 100, amber >= 90 | percent | file docs/generated/interp_readiness.json |
| 2 | `interp_startup_ms`: Interpreter startup (CPU) | green <= 50, amber <= 200 | ms | file docs/generated/measured.json |
| 2 | `interp_kernels_slower`: Kernels where the interpreter is slower than Python | green <= 0, amber <= 3 | kernels | file bench/interp/compare.json |
| 2 | `interp_kernels_slower_than_node`: Kernel x size pairs (1x/10x/100x) where the interpreter is above 0.9x Node's total CPU time | green <= 0, amber <= 2 | pairs | file bench/interp/compare-node.json + scaling-node.json |
| 2 | `interp_f32_vs_python3`: f32 kernel x size pairs where the interpreter's steady time is slower than python3 | green <= 0, amber <= 1 | pairs | file bench/interp/scaling-node.json |
| 2 | `interp_startup_vs_node`: Interpreter start-up CPU over Node's (hello kernel) | green <= 0.9, amber <= 1.1 | x | file bench/interp/compare-node.json |
| 3 | `build_rss_growth`: Library build peak memory growth, N=200 over N=50 | green <= 4.5, amber <= 8 | x | results build-meter.json |
| 3 | `build_wall_growth`: Library build wall-time growth, N=200 over N=50 | green <= 4.5, amber <= 8 | x | results build-meter.json |
| 3 | `build_rss_n200_mb`: Library build peak memory at N=200 (8 GB laptop budget) | green <= 4096, amber <= 6144 | MB | results build-meter.json |
| 3 | `build_wall_n200_s`: Library build wall time at N=200 (4 cores) | green <= 120, amber <= 600 | s | results build-meter.json |
| 3 | `engine_rss_mb`: Flagship engine library transpile peak memory | green <= 4096, amber <= 6144 | MB | results engine-transpile.json |
| 3 | `engine_wall_s`: Flagship engine library transpile wall time | green <= 300, amber <= 900 | s | results engine-transpile.json |
| 4 | `agent_cost_ratio`: Pilot-7 cost per task, Windjammer over Rust | green <= 1, amber <= 1.5 | x | results pilot7.json |
| 4 | `agent_pass_rate`: Pilot-7 Windjammer pass rate | green >= 0.9, amber >= 0.7 | ratio | results pilot7.json |
| 4 | `agent_token_ratio`: Tokens to write a task, Windjammer over Rust (reference solutions) | green <= 1, amber <= 1.3 | x | file docs/generated/measured.json |
| 4 | `agent_fix_coverage`: Error codes seen with a machine fix | green >= 0.8, amber >= 0.4 | ratio | file docs/generated/measured.json |
| 4 | `agent_ref_failing`: Pilot-7 reference solutions failing `wj run --verify` | green <= 0, amber <= 2 | solutions | results pilot7.json |
| 5 | `engine_native_errors`: Flagship engine library native build errors | green <= 0, amber <= 50 | errors | results targets.json |
| 5 | `web_stage`: Flagship engine web target stage reached (0a=0, 1, 2, ...) | green >= 2, amber >= 1 | stage | results targets.json |
| 5 | `playground_parity_failures`: Playground samples that differ from the compiled run | green <= 0, amber <= 3 | samples | results targets.json |
| 6 | `eco_packages`: Ecosystem packages | green >= 60, amber >= 40 | packages | file ecosystem packages/ (or results ecosystem.json) |
| 6 | `eco_without_tests`: Ecosystem packages without tests | green <= 0, amber <= 5 | packages | file ecosystem packages/ (or results ecosystem.json) |
| 6 | `eco_sweep_failing`: Ecosystem sweep failures | green <= 0, amber <= 3 | tests | results ecosystem.json |
| 6 | `orphan_tests`: Orphan tests (no runner reaches them) | green <= 0, amber <= 3 | tests | results docs.json |
| 7 | `book_pages`: Book pages | green >= 60, amber >= 40 | pages | wj-docs gen --out (metrics.json) |
| 7 | `features_uncovered`: Registry features without a book page | green <= 0, amber <= 3 | features | wj-docs gen --out (metrics.json) |
| 7 | `docs_stale_numbers`: Stale or hand-typed numbers (docs-truth claims) | green <= 0, amber <= 5 | claims | results docs.json |
| 7 | `roadmap_open_gaps`: Open or partial gaps in the ranked known-gaps table | green <= 0, amber <= 10 | gaps | file docs/known-gaps.md |
| 8 | `fmt_failing_files`: Files failing cargo fmt --check | green <= 0, amber <= 20 | files | results fmt.json |
| 8 | `hygiene_allowlist`: Public hygiene allowlist entries | green <= 0, amber <= 10 | entries | file docs/public-hygiene-allowlist.txt |
| 8 | `trailer_commits`: Commits carrying a session trailer in history | green <= 0, amber <= 10 | commits | git log |
| 8 | `governance_missing`: Governance files missing across the public repos | green <= 0, amber <= 0 | files | file README LICENSE CODE_OF_CONDUCT CONTRIBUTING SECURITY |
| 8 | `large_files`: Tracked files over 1 MB | green <= 0, amber <= 20 | files | git ls-tree |
| 9 | `suite_age_days`: Age of the last full-suite result | green <= 7, amber <= 14 | days | results suite.json |
| 9 | `suite_commits_behind`: Commits on the head since the full-suite result | green <= 20, amber <= 100 | commits | results suite.json |
| 9 | `suite_new_failures`: New failures (not in the known list) in the last full-suite result | green <= 0, amber <= 0 | tests | results suite.json |
| 10 | `ib_conformance_failing`: Interpreter conformance and spec programs not passing | green <= 0, amber <= 5 | programs | file tests/conformance/backend_results.tsv |
| 10 | `ib_correctness_bugs`: Open interpreter-correctness bugs in the task tracker | green <= 0, amber <= 3 | bugs | tracker `list --label interp-correctness` in WJ_TASKS |
| 10 | `ib_bug_issues_open`: Open GitHub issues labeled `bug` on the compiler repository | green <= 0, amber <= 3 | issues | gh `issue list --label bug --state open` on WJ_BUG_REPO |
| 10 | `ib_parity_divergences`: Interpreted vs compiled divergences on the drift corpus (ledger entries) | green <= 0, amber <= 20 | cases | file tests/drift_corpus/known_divergences.txt |
| 10 | `ib_test_linux`: `wj test --interpret` failures on the full suite, Linux | green <= 0, amber <= 3 | tests | results interp-test-linux.json |
| 10 | `ib_test_macos`: `wj test --interpret` failures on the full suite, macOS | green <= 0, amber <= 3 | tests | results interp-test-macos.json |
| 10 | `ib_test_windows`: `wj test --interpret` failures on the full suite, Windows | green <= 0, amber <= 3 | tests | results interp-test-windows.json |
| 10 | `ib_node_rows_lost`: Node bench rows (start-up and every kernel x size pair) where the interpreter is above 0.9x Node's CPU | green <= 0, amber <= 2 | rows | file bench/interp/compare-node.json + scaling-node.json |
| 10 | `ib_cost_vs_rust`: Pilot-7 cost per task, Windjammer over Rust | green <= 1, amber <= 1.5 | x | results pilot7.json |
| 10 | `ib_pass_rate`: Pilot-7 Windjammer pass rate | green >= 0.9, amber >= 0.7 | ratio | results pilot7.json |
| 10 | `ib_fix_coverage`: Error codes seen with a machine fix | green >= 0.8, amber >= 0.4 | ratio | file docs/generated/measured.json |
| 10 | `ib_friction_open`: Open agent-friction events | green <= 0, amber <= 5 | events | file docs/generated/measured.json |
| 10 | `ib_f32_vs_python3`: f32 kernel x size pairs where the interpreter's steady time is slower than python3 | green <= 0, amber <= 1 | pairs | file bench/interp/scaling-node.json |
| 10 | `ib_compute_vs_rust`: Compute kernels after warmup: interpreted speed as a share of compiled Rust (rust time / interpreter time) | green >= 0.5, amber >= 0.4 | ratio | results interp-vs-rust.json |
| 10 | `ib_io_vs_rust`: Library and I/O workloads: interpreted speed as a share of compiled Rust (rust time / interpreter time) | green >= 0.8, amber >= 0.7 | ratio | results interp-vs-rust.json |
| 10 | `ib_switches_off`: Qualified switches (--for-mut-lower, --jit-inline-step) not on by default | green <= 0, amber <= 1 | switches | file src/interpreter/runner.rs |
| 10 | `ib_switch_parity`: Switch qualification: ecosystem, game and tool kernels where the walker and the switched-on engine disagree | green <= 0, amber <= 2 | kernels | results interp-switch-qual.json |
| 10 | `ib_switch_timing`: Switch qualification: kernels slower with the switches on than off | green <= 0, amber <= 1 | kernels | results interp-switch-qual.json |
| 10 | `ib_heuristic_surface`: Interpreter heuristic surface (src/interpreter, same scan as the compiler's) | green <= 0, amber <= 50 | sites | results interp-heuristics.json |
| 10 | `ib_resume_stages_open`: Inline-resume stages C0-C3 not merged | green <= 0, amber <= 2 | stages | file stage markers (see the definition) |
| 10 | `ib_dogfood_ecosystem`: Ecosystem test suites interpreted: failing tests | green <= 0, amber <= 3 | tests | results interp-dogfood.json |
| 10 | `ib_dogfood_game`: Dogfood game test suite interpreted: failing tests | green <= 0, amber <= 3 | tests | results interp-dogfood.json |
| 10 | `ib_dogfood_tool`: Dogfood tool (editor) test suite interpreted: failing tests | green <= 0, amber <= 3 | tests | results interp-dogfood.json |
<!-- scorecard:end definition -->

## Latest run

<!-- scorecard:begin run -->
Head `02bb23989331`, run at epoch 1797958921, results older than 8 days count as stale.

**19 green, 11 amber, 11 red, 9 stale, 23 missing** of 73 criteria.

### 1. Language and compiler correctness

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| RED | `known_test_failures`: Known failing tests (ledger lines) | 49 tests | green <= 0, amber <= 40 | .config/known-test-failures.txt |
| RED | `drift_ledger`: Interpreter/compiled drift ledger lines | 30 lines | green <= 0, amber <= 20 | tests/drift_corpus/known_divergences.txt |
| RED | `rustc_rejects`: Golden programs rustc rejects | 72 programs | green <= 0, amber <= 25 | tests/golden/rustc_rejects.txt |
| RED | `friction_events_open`: Open agent-friction events | 9 events | green <= 0, amber <= 5 | measured.json cost.friction.events_open |
| GREEN | `friction_over_ratchet`: Agent-cost measures worse than their ratchet | 0 measures | green <= 0, amber <= 0 | ratchet.json against measured.json |
| AMBER | `width_owners`: D-WIDTH-OWNERS findings (recorded baseline) | 19 findings | green <= 0, amber <= 20 | tests/golden/explain_counts.txt |
| GREEN | `width_owners_over_ratchet`: D-WIDTH-OWNERS live count above its ratchet | 0 findings | green <= 0, amber <= 0 | live 7 vs ratchet 19; results/explain-counts.json at 1fe01cadf432, 0.78 days old |
| AMBER | `ir_opaque_exprs`: Conformance-corpus expressions without a static type in the typed IR (recorded baseline) | 36 expressions | green <= 0, amber <= 50 | tests/golden/ir_opaque_exprs.txt |
| RED | `heuristic_surface`: Heuristic surface (name matches, arm names, fallback/legacy) | 654 sites | green <= 0, amber <= 0 | docs/heuristic-allowlist.toml |
| GREEN | `heuristic_published_gap`: Heuristic total published in the burn-down differs from the allow-list | 0 sites | green <= 0, amber <= 0 | published 654 vs allow-list 654 |
| AMBER | `ownership_conflicts`: Ownership design-conflict tests ledgered (open) | 7 tests | green <= 0, amber <= 10 | named in the burn-down C5 design-conflict section |

### 2. Interpreter

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| STALE | `interp_r2`: R2 no silent divergence | n/a | green >= 100, amber >= 90 | interp_readiness.json last committed 47.33 days ago (limit 14) |
| STALE | `interp_r4`: R4 fast enough | n/a | green >= 100, amber >= 90 | interp_readiness.json last committed 47.33 days ago (limit 14) |
| STALE | `interp_r5`: R5 diagnostics agree | n/a | green >= 100, amber >= 90 | interp_readiness.json last committed 47.33 days ago (limit 14) |
| STALE | `interp_r7`: R7 stability over the last 20 commits | n/a | green >= 100, amber >= 90 | interp_readiness.json last committed 47.33 days ago (limit 14) |
| GREEN | `interp_startup_ms`: Interpreter startup (CPU) | 20 ms | green <= 50, amber <= 200 | measured.json book.startup.interpret_cpu_ms |
| GREEN | `interp_kernels_slower`: Kernels where the interpreter is slower than Python | 0 kernels | green <= 0, amber <= 3 | resolved engine vs python3, bench/interp/compare.json |
| RED | `interp_kernels_slower_than_node`: Kernel x size pairs (1x/10x/100x) where the interpreter is above 0.9x Node's total CPU time | 12 pairs | green <= 0, amber <= 2 | kernel x size pairs, resolved vs node total CPU (above 0.9x counts), compare-node.json 1x + scaling-node.json |
| RED | `interp_f32_vs_python3`: f32 kernel x size pairs where the interpreter's steady time is slower than python3 | 4 pairs | green <= 0, amber <= 1 | nbodyf32/ecsf32 x 1x/10x/100x, resolved steady vs python3 steady, bench/interp/scaling-node.json |
| GREEN | `interp_startup_vs_node`: Interpreter start-up CPU over Node's (hello kernel) | 0.08 x | green <= 0.9, amber <= 1.1 | resolved over node CPU on the startup (hello) kernel, bench/interp/compare-node.json |

### 3. Build cost

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| MISSING | `build_rss_growth`: Library build peak memory growth, N=200 over N=50 | n/a | green <= 4.5, amber <= 8 | missing: results/build-meter.json (written by the PC verification flow) |
| MISSING | `build_wall_growth`: Library build wall-time growth, N=200 over N=50 | n/a | green <= 4.5, amber <= 8 | missing: results/build-meter.json (written by the PC verification flow) |
| MISSING | `build_rss_n200_mb`: Library build peak memory at N=200 (8 GB laptop budget) | n/a | green <= 4096, amber <= 6144 | missing: results/build-meter.json (written by the PC verification flow) |
| MISSING | `build_wall_n200_s`: Library build wall time at N=200 (4 cores) | n/a | green <= 120, amber <= 600 | missing: results/build-meter.json (written by the PC verification flow) |
| GREEN | `engine_rss_mb`: Flagship engine library transpile peak memory | 1420.16 MB | green <= 4096, amber <= 6144 | results/engine-transpile.json at 1fe01cadf432, 0.79 days old |
| GREEN | `engine_wall_s`: Flagship engine library transpile wall time | 162.98 s | green <= 300, amber <= 900 | results/engine-transpile.json at 1fe01cadf432, 0.79 days old |

### 4. Agent cost

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| AMBER | `agent_cost_ratio`: Pilot-7 cost per task, Windjammer over Rust | 1.43 x | green <= 1, amber <= 1.5 | wj_cost_per_task_usd/rust_cost_per_task_usd; results/pilot7.json at 1fe01cadf432, 0.83 days old |
| GREEN | `agent_pass_rate`: Pilot-7 Windjammer pass rate | 0.95 ratio | green >= 0.9, amber >= 0.7 | results/pilot7.json at 1fe01cadf432, 0.83 days old |
| AMBER | `agent_token_ratio`: Tokens to write a task, Windjammer over Rust (reference solutions) | 1.26 x | green <= 1, amber <= 1.3 | measured.json cost.write.ref_token_ratio_wj_over_rust |
| RED | `agent_fix_coverage`: Error codes seen with a machine fix | 0 ratio | green >= 0.8, amber >= 0.4 | measured.json cost.diag.fix_coverage |
| GREEN | `agent_ref_failing`: Pilot-7 reference solutions failing `wj run --verify` | 0 solutions | green <= 0, amber <= 2 | 9 of 9 verify; results/pilot7.json at 1fe01cadf432, 0.83 days old |

### 5. Targets and backends

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| MISSING | `engine_native_errors`: Flagship engine library native build errors | n/a | green <= 0, amber <= 50 | missing: results/targets.json (written by the PC verification flow) |
| MISSING | `web_stage`: Flagship engine web target stage reached (0a=0, 1, 2, ...) | n/a | green >= 2, amber >= 1 | missing: results/targets.json (written by the PC verification flow) |
| MISSING | `playground_parity_failures`: Playground samples that differ from the compiled run | n/a | green <= 0, amber <= 3 | missing: results/targets.json (written by the PC verification flow) |

### 6. Ecosystem

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| GREEN | `eco_packages`: Ecosystem packages | 72 packages | green >= 60, amber >= 40 | live: ecosystem packages/ |
| GREEN | `eco_without_tests`: Ecosystem packages without tests | 0 packages | green <= 0, amber <= 5 | live: ecosystem packages/ |
| GREEN | `eco_sweep_failing`: Ecosystem sweep failures | 0 tests | green <= 0, amber <= 3 | 89 of 89 pass; results/ecosystem.json at 1fe01cadf432, 0.78 days old |
| GREEN | `orphan_tests`: Orphan tests (no runner reaches them) | 0 tests | green <= 0, amber <= 3 | results/docs.json at a4eb17565de2, 0.98 days old |

### 7. Docs

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| MISSING | `book_pages`: Book pages | n/a | green >= 60, amber >= 40 | wj-docs was not found: set WJ_DOCS to a built wj-docs (build it through your build gate: cargo build --release --bin wj-docs) |
| MISSING | `features_uncovered`: Registry features without a book page | n/a | green <= 0, amber <= 3 | wj-docs was not found: set WJ_DOCS to a built wj-docs (build it through your build gate: cargo build --release --bin wj-docs) |
| GREEN | `docs_stale_numbers`: Stale or hand-typed numbers (docs-truth claims) | 0 claims | green <= 0, amber <= 5 | results/docs.json at a4eb17565de2, 0.98 days old |
| AMBER | `roadmap_open_gaps`: Open or partial gaps in the ranked known-gaps table | 8 gaps | green <= 0, amber <= 10 | docs/known-gaps.md ranked table |

### 8. Public readiness

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| RED | `fmt_failing_files`: Files failing cargo fmt --check | 1018 files | green <= 0, amber <= 20 | results/fmt.json at 1fe01cadf432, 0.78 days old |
| GREEN | `hygiene_allowlist`: Public hygiene allowlist entries | 0 entries | green <= 0, amber <= 10 | docs/public-hygiene-allowlist.txt |
| AMBER | `trailer_commits`: Commits carrying a session trailer in history | 9 commits | green <= 0, amber <= 10 | git log, session or attribution trailers |
| GREEN | `governance_missing`: Governance files missing across the public repos | 0 files | green <= 0, amber <= 0 | checked: compiler, windjammer-ecosystem |
| AMBER | `large_files`: Tracked files over 1 MB | 1 files | green <= 0, amber <= 20 | git ls-tree at HEAD |

### 9. Verification freshness

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| MISSING | `suite_age_days`: Age of the last full-suite result | n/a | green <= 7, amber <= 14 | missing: results/suite.json (written by the PC verification flow) |
| MISSING | `suite_commits_behind`: Commits on the head since the full-suite result | n/a | green <= 20, amber <= 100 | missing: results/suite.json (written by the PC verification flow) |
| MISSING | `suite_new_failures`: New failures (not in the known list) in the last full-suite result | n/a | green <= 0, amber <= 0 | missing: results/suite.json (written by the PC verification flow) |

### 10. Interpreter beta

| Status | Criterion | Now | Rule | Evidence |
|---|---|---|---|---|
| STALE | `ib_conformance_failing`: Interpreter conformance and spec programs not passing | n/a | green <= 0, amber <= 5 | tests/conformance/backend_results.tsv last committed 28.63 days ago (limit 14) |
| MISSING | `ib_correctness_bugs`: Open interpreter-correctness bugs in the task tracker | n/a | green <= 0, amber <= 3 | WJ_TASKS is not set (set it to the task-tracker checkout, the one with tools/tasks/tasks.wj) |
| GREEN | `ib_bug_issues_open`: Open GitHub issues labeled `bug` on the compiler repository | 0 issues | green <= 0, amber <= 3 | live: gh `issue list --label bug --state open` on jeffreyfriedman/windjammer (none) |
| RED | `ib_parity_divergences`: Interpreted vs compiled divergences on the drift corpus (ledger entries) | 30 cases | green <= 0, amber <= 20 | tests/drift_corpus/known_divergences.txt |
| MISSING | `ib_test_linux`: `wj test --interpret` failures on the full suite, Linux | n/a | green <= 0, amber <= 3 | missing: results/interp-test-linux.json (written by the PC verification flow) |
| MISSING | `ib_test_macos`: `wj test --interpret` failures on the full suite, macOS | n/a | green <= 0, amber <= 3 | missing: results/interp-test-macos.json (written by the PC verification flow) |
| MISSING | `ib_test_windows`: `wj test --interpret` failures on the full suite, Windows | n/a | green <= 0, amber <= 3 | missing: results/interp-test-windows.json (written by the PC verification flow) |
| STALE | `ib_node_rows_lost`: Node bench rows (start-up and every kernel x size pair) where the interpreter is above 0.9x Node's CPU | n/a | green <= 0, amber <= 2 | bench/interp/compare-node.json last committed 26.63 days ago (limit 14) |
| AMBER | `ib_cost_vs_rust`: Pilot-7 cost per task, Windjammer over Rust | 1.43 x | green <= 1, amber <= 1.5 | wj_cost_per_task_usd/rust_cost_per_task_usd; results/pilot7.json at 1fe01cadf432, 0.83 days old |
| GREEN | `ib_pass_rate`: Pilot-7 Windjammer pass rate | 0.95 ratio | green >= 0.9, amber >= 0.7 | results/pilot7.json at 1fe01cadf432, 0.83 days old |
| STALE | `ib_fix_coverage`: Error codes seen with a machine fix | n/a | green >= 0.8, amber >= 0.4 | docs/generated/measured.json last committed 39.15 days ago (limit 14) |
| STALE | `ib_friction_open`: Open agent-friction events | n/a | green <= 0, amber <= 5 | docs/generated/measured.json last committed 39.15 days ago (limit 14) |
| STALE | `ib_f32_vs_python3`: f32 kernel x size pairs where the interpreter's steady time is slower than python3 | n/a | green <= 0, amber <= 1 | bench/interp/scaling-node.json last committed 26.63 days ago (limit 14) |
| MISSING | `ib_compute_vs_rust`: Compute kernels after warmup: interpreted speed as a share of compiled Rust (rust time / interpreter time) | n/a | green >= 0.5, amber >= 0.4 | missing: results/interp-vs-rust.json (written by the PC verification flow) |
| MISSING | `ib_io_vs_rust`: Library and I/O workloads: interpreted speed as a share of compiled Rust (rust time / interpreter time) | n/a | green >= 0.8, amber >= 0.7 | missing: results/interp-vs-rust.json (written by the PC verification flow) |
| AMBER | `ib_switches_off`: Qualified switches (--for-mut-lower, --jit-inline-step) not on by default | 1 switches | green <= 0, amber <= 1 | src/interpreter/runner.rs clap defaults (off: --jit-inline-step) |
| MISSING | `ib_switch_parity`: Switch qualification: ecosystem, game and tool kernels where the walker and the switched-on engine disagree | n/a | green <= 0, amber <= 2 | missing: results/interp-switch-qual.json (written by the PC verification flow) |
| MISSING | `ib_switch_timing`: Switch qualification: kernels slower with the switches on than off | n/a | green <= 0, amber <= 1 | missing: results/interp-switch-qual.json (written by the PC verification flow) |
| RED | `ib_heuristic_surface`: Interpreter heuristic surface (src/interpreter, same scan as the compiler's) | 559 sites | green <= 0, amber <= 50 | results/interp-heuristics.json at a4eb17565de2, 0.98 days old |
| AMBER | `ib_resume_stages_open`: Inline-resume stages C0-C3 not merged | 2 stages | green <= 0, amber <= 2 | stage artifacts at HEAD (not merged: C2, C3) |
| MISSING | `ib_dogfood_ecosystem`: Ecosystem test suites interpreted: failing tests | n/a | green <= 0, amber <= 3 | missing: results/interp-dogfood.json (written by the PC verification flow) |
| MISSING | `ib_dogfood_game`: Dogfood game test suite interpreted: failing tests | n/a | green <= 0, amber <= 3 | missing: results/interp-dogfood.json (written by the PC verification flow) |
| MISSING | `ib_dogfood_tool`: Dogfood tool (editor) test suite interpreted: failing tests | n/a | green <= 0, amber <= 3 | missing: results/interp-dogfood.json (written by the PC verification flow) |
<!-- scorecard:end run -->
