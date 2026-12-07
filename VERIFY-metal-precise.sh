#!/bin/sh
# VERIFY-metal-precise.sh: W1 (fast-math probe) + W5 (Metal precise-math patch). Written without building; not yet run.
# Needs a Mac with a hardware Metal GPU (macOS 15+ for the mathMode path; older uses setFastMathEnabled(false)).
# Run from anywhere: ./VERIFY-metal-precise.sh   (one slot2 invocation, one private cargo target, two test runs)
#   run 1: stock crates.io wgpu-hal 29.0.4, WJ_PROBE_EXPECT=fast    -> must PASS, i.e. the probe sees FAST math
#   run 2: third_party/wgpu-hal-29.0.4-metal-precise via --config patch, WJ_PROBE_EXPECT=precise -> must PASS
# Read the "W1 PROBE" lines (--nocapture). Expected: run 1 MATH=fast, run 2 MATH=precise. Exit 0 only if both hold.
# If run 1 reports MATH=precise, Metal's default is not fast on this machine/OS: the premise of W5 is wrong, report it.
# If run 1 fails to compile or run, nothing else is meaningful. Cargo.lock is restored after the patched run.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
SLOT2=${WJ_SLOT2_BIN:-$ROOT/../../bin/slot2.sh}
[ -x "$SLOT2" ] || SLOT2="$HOME/src/wj-wt/bin/slot2.sh"   # fallback: the documented location
export WJ_VERIFY_ROOT="$ROOT"
exec "$SLOT2" run -k metal-precise -- sh -c '
  set -u
  cd "$WJ_VERIFY_ROOT" || exit 2
  PATCH_DIR="$WJ_VERIFY_ROOT/third_party/wgpu-hal-29.0.4-metal-precise"
  echo "=== run 1: STOCK wgpu-hal 29.0.4 (expect fast math) ==="
  WJ_PROBE_EXPECT=fast cargo test -p wj_gpu --test w1_fastmath_probe -- --nocapture --test-threads=1
  r1=$?
  echo "=== run 2: PATCHED wgpu-hal (expect precise math) ==="
  cp Cargo.lock "$WJ_VERIFY_ROOT/.Cargo.lock.metal-precise.bak"
  WJ_PROBE_EXPECT=precise cargo test -p wj_gpu --test w1_fastmath_probe \
    --config "patch.crates-io.wgpu-hal.path=\"$PATCH_DIR\"" -- --nocapture --test-threads=1
  r2=$?
  mv "$WJ_VERIFY_ROOT/.Cargo.lock.metal-precise.bak" Cargo.lock
  echo "=== result: run1(stock, fast expected)=$r1 run2(patched, precise expected)=$r2 ==="
  [ "$r1" -eq 0 ] && [ "$r2" -eq 0 ]
'
