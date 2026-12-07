#!/bin/sh
# VERIFY-metal-precise.sh: W1 (fast-math probe) against the carried Metal precise-math patch (W5).
# Needs a Mac with a hardware Metal GPU outside a sandbox (inside one, Metal gives no device and the probe prints
# "W1 PROBE SKIPPED"; that is not a pass). The workspace carries third_party/wgpu-hal-29.0.4-metal-precise through
# [patch.crates-io], so this build is the patched one: WJ_PROBE_EXPECT=precise must PASS.
# Run from anywhere. To run the probe under a build wrapper (a shared-build gate on a busy machine), set
# WJ_BUILD_WRAPPER to the command that runs its arguments (for example `WJ_BUILD_WRAPPER="my-gate run --"`);
# without it the probe runs with plain cargo.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
cd "$ROOT" || exit 2
WJ_PROBE_EXPECT=precise ${WJ_BUILD_WRAPPER:-} cargo test -p wj_gpu --test w1_fastmath_probe -- --nocapture --test-threads=1
