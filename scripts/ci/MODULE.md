# scripts/ci

Runs on the GitHub runner for the offload route (`.github/workflows/offload.yml`); the local side is `scripts/wj/ci.wj`.

- `shard.wj`: runs one shard (`--kind suite|tests|mutants`), always writes `shard.json` (expected vs executed tests, counts, problems); exits 1 on zero tests, an uncovered expected set, or zero mutants tested.
- `aggregate.sh MATRIX SHARDS_DIR TESTED_SHA [KNOWN]`: merges shard records into `result.json`; exit 0 green, 1 new failures, 11 wrong sha, 12 an empty run or a coverage hole.
- macOS: a lane holds at most 2 macOS shards and all open tickets together at most 5 (GitHub Free; submit exits 15). A shard GitHub gave no runner is INCOMPLETE(no-runner); retry it with `ci.sh submit ... --macos macos-15-intel` (labels: macos-latest, macos-15-intel, macos-26-intel; macos-13 is gone).
- `selftest/`: scratch-world fixtures (fake execute.sh, gh, cargo) used by `scripts/wj/ci.sh selftest`.
- `clippy-ratchet.sh` + `clippy-baseline.toml`: per-lint clippy diagnostic counts that may only go down (`--update` shrinks, `--rebase` resets); run in the `lint` job of `.github/workflows/test.yml`.

Invariant: nothing here may read secrets or touch anything but the checked-out tree and the artifact files.
