#!/usr/bin/env bash
# The platform-cfg gate's merge-base check (docs/design/platform-boundary.md, "The invariant and where it is enforced").
#   scripts/ci/platform-cfg-merge-base.sh [BASE_BRANCH]
# Fetches the history the check needs and runs it with WJ_REQUIRE_MERGE_BASE=1, so a base that cannot be reached is a
# FAILURE here, never a "NOT CHECKED" pass. Every fetch error fails the step (set -e): nothing is swallowed.
# Run by the `linux:platform-cfg-merge-base` step of scripts/ci/jobs/platform-cfg.steps (lane job `tests:#platform-cfg`).
set -euo pipefail
cd "$(dirname "$0")/../.."
BASE="${1:-next/v0.50.0}"
remote="${PLATFORM_CFG_REMOTE:-origin}"
if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
  git fetch --no-tags --unshallow "$remote"
fi
git fetch --no-tags "$remote" "+refs/heads/$BASE:refs/remotes/$remote/$BASE"
. "$(pwd)/scripts/lib/test-count.sh"
log=$(mktemp "${TMPDIR:-/tmp}/platform-cfg-merge-base.XXXXXX")
rc=0
WJ_REQUIRE_MERGE_BASE=1 WJ_PLATFORM_CFG_BASE="refs/remotes/$remote/$BASE" \
  cargo test --release --test all -- --exact platform_cfg_gate_test::the_baseline_is_not_longer_than_the_merge_bases >"$log" 2>&1 || rc=$?
cat "$log"
if [ "$rc" -ne 0 ]; then rm -f "$log"; exit "$rc"; fi
tc_require "$log" || { rm -f "$log"; exit 1; }
rm -f "$log"
