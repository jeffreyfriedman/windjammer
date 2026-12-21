#!/usr/bin/env bash
# The ONE path that lowers ratchet ceilings (docs/design/generated-files-out-of-git.md, step 3).
#
# Ceilings are inequalities: the PR gate checks measured <= ceiling, and a measurement below its ceiling only prints
# `ratchet note: can tighten: ...`. Run this after an improvement to write the lower numbers, then commit the diff:
#   scripts/ratchet-tighten.sh          lower every ceiling that has regenerate support
#   scripts/ratchet-tighten.sh --check  run the guards against the merge-base without writing anything
#
# It never raises a row (the regenerate tests refuse). Raising is a deliberate edit with a reason:
#   # ratchet-raise <value>: <reason>
#   "key" = <value>
# The marker must be new relative to the merge-base (WJ_RATCHET_BASE) and cover the value. Ceilings with no
# regenerator (test-isolation, tmp, public-hygiene, ledgers, agent-cost, rust gaps) are lowered by hand: the guard only
# rejects rises, so editing a number down or deleting a row is always accepted.
set -euo pipefail
tmpd=$(mktemp -d "${TMPDIR:-/tmp}/ratchet-tighten.XXXXXX")
trap 'rm -rf "$tmpd"' EXIT
cd "$(dirname "$0")/.."
. "$(pwd)/scripts/lib/ratchet-base.sh"
. "$(pwd)/scripts/lib/test-count.sh"
if [ "${1:-}" = "--check" ]; then
  log=$(mktemp "$tmpd/ratchet-check.XXXXXX")
  cargo test --release --test all ratchet_guard_test:: >"$log" 2>&1 || { cat "$log"; rm -f "$log"; exit 1; }
  tc_require "$log" || { rm -f "$log"; exit 1; }
  rm -f "$log"; echo "ratchet guards pass against ${WJ_RATCHET_BASE:-<no base: ceiling files only>}"; exit 0
fi
[ $# -eq 0 ] || { echo "usage: $0 [--check]" >&2; exit 2; }
run() {
  local log; log=$(mktemp "$tmpd/ratchet-tighten.XXXXXX")
  "$@" >"$log" 2>&1 || { cat "$log"; rm -f "$log"; exit 1; }
  rm -f "$log"
}
run scripts/update-architecture-baselines.sh
for t in bare_name_lookup_ratchet_test::regenerate_bare_name_lookup_baseline \
         location_dependence_ratchet_test::regenerate \
         heuristic_surface_test::regenerate_heuristic_baseline; do
  log=$(mktemp "$tmpd/ratchet-tighten.XXXXXX")
  cargo test --release --test all "$t" -- --ignored >"$log" 2>&1 || { cat "$log"; rm -f "$log"; exit 1; }
  tc_require "$log" || { rm -f "$log"; exit 1; }
  rm -f "$log"
done
log=$(mktemp "$tmpd/ratchet-tighten.XXXXXX")
REACH_BLESS=1 cargo test --release --test all capability_reachability_test:: >"$log" 2>&1 || { cat "$log"; rm -f "$log"; exit 1; }
rm -f "$log"
git --no-pager diff --stat -- docs tests/ledgers || true
echo "Ceilings lowered. Review the diff; the guard (scripts/ratchet-tighten.sh --check) proves nothing rose."
