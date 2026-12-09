# scripts/ci

Runs on the GitHub runner for the offload route (`.github/workflows/offload.yml`); the local side is `scripts/wj/ci.wj`.

- `shard.wj`: runs one shard (`--kind suite|tests|mutants`), always writes `shard.json` (expected vs executed tests, counts, problems); exits 1 on zero tests, an uncovered expected set, or zero mutants tested.
- `aggregate.sh MATRIX SHARDS_DIR TESTED_SHA [KNOWN]`: merges shard records into `result.json`; exit 0 green, 1 new failures, 11 wrong sha, 12 an empty run or a coverage hole.
- `selftest/`: scratch-world fixtures (fake execute.sh, gh, cargo) used by `scripts/wj/ci.sh selftest`.
- `clippy-ratchet.sh` + `clippy-baseline-<os>.toml` (linux, macos, windows): per-lint, per-OS clippy diagnostic counts that may only go down (`--update` shrinks, `--rebase` resets, `--os` picks a baseline); run on all three OSes by the `clippy-ratchet` matrix job of `.github/workflows/test.yml` with a pinned toolchain. Kept in shell: it must run before and without a built `wj`, on bare runners.

Invariant: nothing here may read secrets or touch anything but the checked-out tree and the artifact files.
