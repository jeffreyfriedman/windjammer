#!/usr/bin/env bash
# Lower the platform-cfg baseline after removing an OS branch from shared code (docs/design/platform-boundary.md).
#   scripts/update-platform-cfg-baseline.sh
# Rewrites scripts/ci/platform-cfg-baseline.txt from the measured sites and refuses when a site is NEW: the baseline
# only shrinks, and tests/platform_cfg_gate_test.rs also compares it with the merge base's.
set -euo pipefail
tmpd=$(mktemp -d "${TMPDIR:-/tmp}/platform-cfg-baseline.XXXXXX")
trap 'rm -rf "$tmpd"' EXIT
cd "$(dirname "$0")/.."
. "$(pwd)/scripts/lib/test-count.sh"
log=$(mktemp "$tmpd/platform-cfg-baseline.XXXXXX")
cargo test --release --test all "platform_cfg_gate_test::update_platform_cfg_baseline" -- --ignored >"$log" 2>&1 || { cat "$log"; rm -f "$log"; exit 1; }
cat "$log"
tc_require "$log" || { rm -f "$log"; exit 1; }
rm -f "$log"
echo "Updated scripts/ci/platform-cfg-baseline.txt"
