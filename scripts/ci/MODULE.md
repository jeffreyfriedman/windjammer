# scripts/ci

Runs on the GitHub runner for the offload route (`.github/workflows/offload.yml`); the local side is `scripts/wj/ci.wj`.

- `shard.wj`: runs one shard (`--kind suite|tests|mutants`), always writes `shard.json` (expected vs executed tests, counts, problems); exits 1 on zero tests, an uncovered expected set, or zero mutants tested.
  - Job-spec options for `tests:` and `tests3os:` (`ci.sh submit --job tests:NAME[,NAME],repeat=10,nocapture=1`): `repeat=N` (1..100) runs the named tests N times against one build, keeping each iteration's full output as `target/shard-logs/iter-NN.log` (uploaded with `shard.json`, whose `iterations` lists the failed names per iteration); `nocapture=1` passes `--nocapture`. Unknown options and bad values are refused (exit 4 in `ci.sh`, exit 2 in `shard.wj`, and the workflow's plan job re-checks the matrix). Cases `e1`-`e3` of `ci.sh selftest`.
  - `shard.json` also carries `failed_output_missing`: failed tests with no `---- NAME stdout ----` block in the log (libtest prints one only when the test's captured output is non-empty), and the Actions log says so in a `NOTE:` line.
- `aggregate.sh MATRIX SHARDS_DIR TESTED_SHA [KNOWN]`: merges shard records into `result.json`; exit 0 green, 1 new failures, 11 wrong sha, 12 an empty run or a coverage hole.
- `ci.sh submit --job testsmac:NAME[,NAME]`: one macOS shard running only the named modules (module names as `suite` shards use them). Use it to split a macOS suite shard that outgrew the 120-minute cap into halves on two lanes; `tests:` is Linux-only and `tests3os:` also spends Windows.
- macOS: a lane holds at most 4 macOS shards and all open tickets together at most 5 (GitHub Free; submit exits 15). A shard GitHub gave no runner is INCOMPLETE(no-runner); retry it with `ci.sh submit ... --macos macos-15-intel` (labels: macos-latest, macos-15-intel, macos-26-intel; macos-13 is gone).
- `jobs/NAME.steps` + `platform-cfg-merge-base.sh`: `#NAME` in a shard's names runs the steps (`step::LABEL`, which must run but is not a listed test). `ci.sh submit` adds `#platform-cfg` to the first Linux suite shard and records the PR's merge base in the job-spec commit (trailers `Platform-cfg-base`, `Platform-cfg-allow-introduce`); the script reads that base, never a branch of the lane's repo.
- `selftest/`: scratch-world fixtures (fake execute.sh, gh, cargo) used by `scripts/wj/ci.sh selftest`.
- `ci_rewrite_dir_test.sh`: selftest case rw1; a history-rewrite directory planted beside a scratch checkout is never run, and the cases that need one SKIP with the reason unless `WJ_CI_REWRITE` names it.
- `clippy-ratchet.sh` + `clippy-baseline-<os>.toml` (linux, macos, windows): per-lint, per-OS clippy diagnostic counts that may only go down (`--update` shrinks, `--rebase` resets, `--os` picks a baseline); run on all three OSes by the `clippy-ratchet` matrix job of `.github/workflows/test.yml` with a pinned toolchain. Kept in shell: it must run before and without a built `wj`, on bare runners.

Invariant: nothing here may read secrets or touch anything but the checked-out tree and the artifact files.
