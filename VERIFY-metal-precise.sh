#!/bin/sh
# VERIFY-metal-precise.sh: W1 (fast-math probe) against the carried Metal precise-math patch (W5).
# Needs a Mac with a hardware Metal GPU outside a sandbox. Inside one, Metal gives no device: the probe then fails
# (WJ_PROBE_EXPECT asks for a verdict), and this script also fails on any "SKIPPED" line, so a skip is never a pass.
# The workspace carries third_party/wgpu-hal-29.0.4-metal-precise through [patch.crates-io], so this build is the
# patched one: WJ_PROBE_EXPECT=precise must PASS.
# Run from anywhere. To run the probe under a build wrapper (a shared-build gate on a busy machine), set
# WJ_BUILD_WRAPPER to the command that runs its arguments (for example `WJ_BUILD_WRAPPER="my-gate run --"`);
# without it the probe runs with plain cargo.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
cd "$ROOT" || exit 2
LOG=$(mktemp "${TMPDIR:-/tmp}/wj-metal-precise.XXXXXX") || exit 2
trap 'rm -f "$LOG"' EXIT
WJ_PROBE_EXPECT=precise ${WJ_BUILD_WRAPPER:-} cargo test -p wj_gpu --test w1_fastmath_probe -- --nocapture --test-threads=1 >"$LOG" 2>&1
rc=$?
cat "$LOG"
if [ "$rc" -ne 0 ]; then
    echo "VERIFY-metal-precise: FAIL (exit $rc)" >&2
    exit 1
fi
if grep -q "SKIPPED" "$LOG"; then
    echo "VERIFY-metal-precise: FAIL (the probe was skipped: no hardware adapter; a skip is not a pass)" >&2
    exit 1
fi
if ! grep -q "W1 PROBE MATH=precise" "$LOG"; then
    echo "VERIFY-metal-precise: FAIL (no precise verdict line)" >&2
    exit 1
fi
echo "VERIFY-metal-precise: PASS"
