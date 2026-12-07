#!/bin/sh
# VERIFY-metal-precise.sh: W1 (fast-math probe) against the carried Metal precise-math patch (W5).
# Needs a Mac with a hardware Metal GPU outside a sandbox (inside one, Metal gives no device and the probe prints
# "W1 PROBE SKIPPED"; that is not a pass). The workspace carries third_party/wgpu-hal-29.0.4-metal-precise through
# [patch.crates-io], so this build is the patched one: WJ_PROBE_EXPECT=precise must PASS.
# Run from anywhere. The build slot script is taken from WJ_SLOT2_BIN, else ../../bin/slot2.sh next to this checkout
# (the worktree layout); without either, the probe runs with plain cargo.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
SLOT2=${WJ_SLOT2_BIN:-$ROOT/../../bin/slot2.sh}
cd "$ROOT" || exit 2
run() { WJ_PROBE_EXPECT=precise cargo test -p wj_gpu --test w1_fastmath_probe -- --nocapture --test-threads=1; }
if [ -x "$SLOT2" ]; then
  export WJ_VERIFY_ROOT="$ROOT"
  exec "$SLOT2" run -k metal-precise -- sh -c 'cd "$WJ_VERIFY_ROOT" && WJ_PROBE_EXPECT=precise cargo test -p wj_gpu --test w1_fastmath_probe -- --nocapture --test-threads=1'
fi
run
