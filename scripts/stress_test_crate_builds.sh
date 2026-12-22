#!/bin/sh
# Stress check for `wj test` on library projects run concurrently: `stress_test_crate_builds.sh [N] [WJ_BIN]`.
#
# Starts N `wj test` runs at once, each in its own copy of the same small library project (the shape of
# tests/test_crate_mut_receiver_test.rs), against a private cache root (WJ_CARGO_TARGET_ROOT), so it neither touches nor
# is disturbed by the real cache. Prints runs / failures / failure rate over ROUNDS rounds (default 3) and the
# "extern location ... does not exist" count (the lost-rlib signature). Exit 0 only when every run passed.
# STRESS_JITTER=S starts each run after a random 0..S second delay (default 0: all at once). STRESS_RUSTDOC_DELAY=S makes
# every doc-test step start S seconds late (a loaded CI machine does that by itself; here it widens the window between a
# build's unit tests and its doc tests). STRESS_KEEP_LOGS=dir copies the log of each failed run there.
# Slow (minutes): run by hand, never from the default suite. Cleans up its own directory on exit.
#   N=8 ROUNDS=3 scripts/stress_test_crate_builds.sh 8 target/debug/wj
N=${1:-8}
WJ=${2:-wj}
ROUNDS=${ROUNDS:-3}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/wj-stress-verify.XXXXXX") || exit 2
trap 'rm -rf "$WORK"' EXIT INT TERM
export WJ_CARGO_TARGET_ROOT=$WORK/cache WJ_CAPS=warn

# Every `wj test` copies windjammer-runtime into its own temp crate. On Linux that copy has fresh file times, which
# cargo's fingerprint reads as "source changed": the runtime unit (same hash in every test crate) is rebuilt, in the
# shared tree, by each concurrent run. macOS keeps the source's times, so no rebuild happens there. FRESH_COPY_MTIMES=1
# (default on macOS) puts a `cargo` shim first on PATH that touches the copy before cargo runs, reproducing the Linux
# behavior; set FRESH_COPY_MTIMES=0 to run without it.
if [ "${FRESH_COPY_MTIMES:-$([ "$(uname -s)" = Darwin ] && echo 1 || echo 0)}" = 1 ]; then
  REAL_CARGO=$(command -v cargo)
  mkdir -p "$WORK/shim"
  printf '#!/bin/sh\n[ -d crates/windjammer-runtime ] && find crates/windjammer-runtime -type f -exec touch {} +\nexec "%s" "$@"\n' "$REAL_CARGO" >"$WORK/shim/cargo"
  chmod +x "$WORK/shim/cargo"
  export PATH=$WORK/shim:$PATH
fi

mkproj() { # dir
  mkdir -p "$1/src" "$1/tests"
  printf '[package]\nname = "line-hub"\nversion = "0.1.0"\n\n[lib]\n' >"$1/wj.toml"
  printf 'pub struct Hub {\n    pub log: Vec<string>,\n}\n\nimpl Hub {\n    pub fn new() -> Hub {\n        Hub { log: Vec::new() }\n    }\n\n    pub fn handle(self, line: string) -> int {\n        self.log.push(line)\n        self.log.len() as int\n    }\n}\n' >"$1/src/lib.wj"
  printf 'use crate::Hub\n\nfn test_handle_counts_lines() {\n    let mut hub = Hub::new()\n    let first = hub.handle("a")\n    let second = hub.handle("b")\n    assert_eq(first, 1)\n    assert_eq(second, 2)\n}\n' >"$1/tests/hub_test.wj"
}

if [ -n "$STRESS_RUSTDOC_DELAY" ]; then
  REAL_RUSTDOC=$(rustc --print sysroot)/bin/rustdoc
  mkdir -p "$WORK/shim"
  printf '#!/bin/sh\nsleep %s\nexec "%s" "$@"\n' "$STRESS_RUSTDOC_DELAY" "$REAL_RUSTDOC" >"$WORK/shim/rustdoc"
  chmod +x "$WORK/shim/rustdoc"
  export RUSTDOC=$WORK/shim/rustdoc
fi

runs=0 fails=0 lost=0
round=1
while [ "$round" -le "$ROUNDS" ]; do
  i=1
  while [ "$i" -le "$N" ]; do
    d=$WORK/p-$round-$i
    mkproj "$d"
    (sleep $(( $(od -An -N2 -tu2 /dev/urandom | tr -d ' ') % (${STRESS_JITTER:-0} + 1) )); cd "$d" && "$WJ" test >"$d/out.log" 2>&1; echo $? >"$d/status") &
    i=$((i + 1))
  done
  wait
  i=1
  while [ "$i" -le "$N" ]; do
    d=$WORK/p-$round-$i
    runs=$((runs + 1))
    if [ "$(cat "$d/status")" != 0 ] || ! grep -q "1 passed" "$d/out.log"; then
      fails=$((fails + 1))
      grep -q "does not exist" "$d/out.log" && lost=$((lost + 1))
      [ -n "$STRESS_KEEP_LOGS" ] && cp "$d/out.log" "$STRESS_KEEP_LOGS/fail-$round-$i.log"
    fi
    i=$((i + 1))
  done
  round=$((round + 1))
done
echo "N=$N rounds=$ROUNDS runs=$runs failed=$fails lost_artifact=$lost"
[ "$fails" -eq 0 ]
