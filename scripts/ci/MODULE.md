# scripts/ci

Runs on the GitHub runner for the offload route (`.github/workflows/offload.yml`); the local side is `scripts/wj/ci.wj`.

- `shard.wj`: runs one shard (`--kind suite|tests|mutants`), reads results from libtest `--logfile` merged with stdout (stdout lines can be swallowed by an in-process fd-1 swap), always writes `shard.json` (expected vs executed tests, counts, problems); exits 1 on zero tests, an uncovered expected set, or zero mutants tested.
- Count cross-check: shard.wj parses cargo's own final `test result:` line and closing `failures:` list (the last of each: a failure replay can hold a nested program's), compares them with its per-test tally and fails the shard (`COUNT MISMATCH`) on any disagreement; `shard.wj --check-log FILE` runs it on a captured log. `selftest/shard_count_selftest.sh` is the must-fail fixture (logs/disagree.log must exit 1, logs/agree.log 0). shard.json is rewritten after every phase with an INCOMPLETE(partial) problem until the shard finishes.
- `aggregate.sh MATRIX SHARDS_DIR TESTED_SHA [KNOWN]`: merges shard records into `result.json`; exit 0 green, 1 new failures, 11 wrong sha, 12 an empty run or a coverage hole.
- macOS: a lane holds at most 4 macOS shards and all open tickets together at most 5 (GitHub Free; submit exits 15). A shard GitHub gave no runner is INCOMPLETE(no-runner); retry it with `ci.sh submit ... --macos macos-15-intel` (labels: macos-latest, macos-15-intel, macos-26-intel; macos-13 is gone).
- `jobs/NAME.steps` + `platform-cfg-merge-base.sh`: `#NAME` in a shard's names runs the steps (`step::LABEL`, which must run but is not a listed test). `ci.sh submit` adds `#platform-cfg` to the first Linux suite shard and records the PR's merge base in the job-spec commit (trailers `Platform-cfg-base`, `Platform-cfg-allow-introduce`); the script reads that base, never a branch of the lane's repo.
- `selftest/`: scratch-world fixtures (fake execute.sh, gh, cargo) used by `scripts/wj/ci.sh selftest`.
- `clippy-ratchet.sh` + `clippy-baseline-<os>.toml` (linux, macos, windows): per-lint, per-OS clippy diagnostic counts that may only go down (`--update` shrinks, `--rebase` resets, `--os` picks a baseline); run on all three OSes by the `clippy-ratchet` matrix job of `.github/workflows/test.yml` with a pinned toolchain. Kept in shell: it must run before and without a built `wj`, on bare runners.

Invariant: nothing here may read secrets or touch anything but the checked-out tree and the artifact files.
