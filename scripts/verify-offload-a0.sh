#!/bin/sh
# Verify rung A0 of interpreter GPU offload in one build slot: build, the corpus and unit tests, then a mutation check
# (the E7 check removed in source) that must turn the prefix-sum test red. Run from anywhere; restores the source.
# SLOT2=<build-slot wrapper> is optional; without it the checks run directly.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BODY='
  set -u
  cd "$1" || exit 2
  F=src/interpreter/resolved/jit/offload.rs
  L0=${TMPDIR:-/tmp}/offload-a0-lib.$$.log
  L=${TMPDIR:-/tmp}/offload-a0.$$.log
  M=${TMPDIR:-/tmp}/offload-a0-mut.$$.log
  # every exit path removes the logs and puts the mutated source back
  trap "rm -f \"\$L0\" \"\$L\" \"\$M\"; if [ -e \"\$F.orig\" ]; then mv \"\$F.orig\" \"\$F\"; fi" EXIT
  cargo build --bin wj || exit 10
  . "$1/scripts/lib/test-count.sh" || exit 2
  cargo test --lib offload > "$L0" 2>&1 || { cat "$L0"; exit 11; }
  tc_require "$L0" || exit 11
  cargo test --test all -- gpu_offload_a0 > "$L" 2>&1 || { cat "$L"; exit 12; }
  tc_require "$L" || exit 12
  # Mutation: drop the E7 check (debug-build mutants are covered by the tests above; this one edits the source).
  cp "$F" "$F.orig"
  sed -i.bak "s/if !mutant(self.it, \"gpunoe7\") {/if false {/" "$F" && rm -f "$F.bak"
  grep -q "if false {" "$F" || { echo "MUTATION NOT APPLIED"; exit 13; }
  # zero-test-ok: a killed mutant fails its run; the failed-count check below proves the test ran
  if cargo test --test all -- gpu_offload_a0_test::refused_loops_name_their_rule > "$M" 2>&1; then
    echo "MUTATION SURVIVED: the corpus does not catch a missing E7 check"; exit 14
  fi
  grep -Eq "test result: FAILED\. [0-9]+ passed; [1-9][0-9]* failed" "$M" || { cat "$M"; echo "MUTANT NOT RUN (build error or 0 tests)"; exit 16; }
  echo "mutation killed: without E7 the prefix sum is no longer refused"
  mv "$F.orig" "$F"
  cargo build --bin wj || exit 15
  echo "VERIFY offload-a0: OK"
'
if [ -n "${SLOT2:-}" ]; then
  exec "$SLOT2" run -k offload-a0 -- sh -c "$BODY" sh "$ROOT"
fi
exec sh -c "$BODY" sh "$ROOT"
