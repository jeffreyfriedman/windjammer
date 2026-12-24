#!/usr/bin/env bash
# The platform-cfg gate's merge-base check on a CI lane (docs/design/platform-boundary.md, "The invariant and where it is enforced").
#   scripts/ci/platform-cfg-merge-base.sh            (run from the job-spec commit that `ci.sh submit` made: HEAD)
# The base is never a branch of the lane's repo: the public next/v0.50.0 can be a stale snapshot, and comparing against it
# would pass vacuously. `ci.sh submit` records the PR's real merge base in the job-spec commit as two trailers:
#   Platform-cfg-base: <sha>                  the scrubbed image of merge-base(SHA, next/v0.50.0); submit checks after the scrub
#                                             that the trailer IS that image (the scrub translates commit ids in messages)
#   Platform-cfg-allow-introduce: yes|no      yes only while no base branch carries the baseline file (the change that
#                                             introduces the gate); once the gate has landed it is always no
# This step unshallows, requires the recorded base to be an ancestor of HEAD, and runs the check with WJ_REQUIRE_MERGE_BASE=1.
# A missing, repeated or malformed trailer, or an unreachable base, fails the step; nothing is swallowed (set -e).
# Run by the `linux:platform-cfg-merge-base` step of scripts/ci/jobs/platform-cfg.steps, which `ci.sh submit` adds to the
# first Linux suite shard of every suite job (PER_PR_STEPS in scripts/wj/ci.wj), and by an explicit `tests:#platform-cfg` job.
# Pull-request mode (.github/workflows/gpu-and-gates.yml): with PLATFORM_CFG_PR_BASE set to the full id of the PR's base
# tip (github.event.pull_request.base.sha) and HEAD checked out at the PR head, the base is merge-base(HEAD, that tip) and
# the opt-in is yes only when that tip has no baseline file, the same rule `ci.sh submit` applies. No trailers are read.
set -euo pipefail
cd "$(dirname "$0")/../.."
fail() { echo "platform-cfg-merge-base: $*" >&2; exit 1; }
msg=$(git log -1 --format=%B HEAD)
# the value of trailer NAME: exactly one `NAME: value` line, or the step fails
trailer() {
  local v n
  n=$(printf '%s\n' "$msg" | grep -c "^$1: " || true)
  [ "$n" -eq 1 ] || fail "HEAD $(git rev-parse --short HEAD) has $n '$1:' trailer lines (want exactly 1; is HEAD a ci.sh submit job-spec commit?)"
  v=$(printf '%s\n' "$msg" | sed -n "s/^$1: //p")
  printf '%s' "$v"
}
remote="${PLATFORM_CFG_REMOTE:-origin}"
unshallow() {
  if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
    git fetch --no-tags --unshallow "$remote"
  fi
}
pr_base="${PLATFORM_CFG_PR_BASE:-}"
if [ -n "$pr_base" ]; then
  [[ "$pr_base" =~ ^[0-9a-f]{40}$ ]] || fail "PLATFORM_CFG_PR_BASE '$pr_base' is not a full commit id"
  unshallow
  git cat-file -e "$pr_base^{commit}" 2>/dev/null || fail "the PR base tip $pr_base is not in this repository's history"
  base=$(git merge-base HEAD "$pr_base") || fail "HEAD and the PR base tip $pr_base have no merge base"
  if git cat-file -e "$pr_base:scripts/ci/platform-cfg-baseline.txt" 2>/dev/null; then allow=no; else allow=yes; fi
else
  base=$(trailer Platform-cfg-base)
  allow=$(trailer Platform-cfg-allow-introduce)
  unshallow
fi
[[ "$base" =~ ^[0-9a-f]{40}$ ]] || fail "Platform-cfg-base '$base' is not a full commit id"
[[ "$allow" == yes || "$allow" == no ]] || fail "Platform-cfg-allow-introduce '$allow' is not yes or no"
git cat-file -e "$base^{commit}" 2>/dev/null || fail "the recorded merge base $base is not in this repository's history"
git merge-base --is-ancestor "$base" HEAD || fail "the recorded merge base $base is not an ancestor of HEAD"
introduce=""
if [ "$allow" = yes ]; then introduce=1; fi
if [ -n "$pr_base" ]; then from="merge base with the PR base tip $pr_base"; else from="recorded by ci.sh submit"; fi
echo "platform-cfg-merge-base: base $base ($from), allow-introduce $allow"
. "$(pwd)/scripts/lib/test-count.sh"
log=$(mktemp "${TMPDIR:-/tmp}/platform-cfg-merge-base.XXXXXX")
trap 'rm -f "$log"' EXIT
rc=0
WJ_REQUIRE_MERGE_BASE=1 WJ_PLATFORM_CFG_BASE="$base" WJ_PLATFORM_CFG_ALLOW_INTRODUCE="$introduce" \
  cargo test --release --test all -- --exact platform_cfg_gate_test::the_baseline_is_not_longer_than_the_merge_bases >"$log" 2>&1 || rc=$?
cat "$log"
if [ "$rc" -ne 0 ]; then exit "$rc"; fi
tc_require "$log" || exit 1
