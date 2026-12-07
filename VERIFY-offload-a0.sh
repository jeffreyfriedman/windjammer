#!/bin/sh
# Verify rung A0 of interpreter GPU offload in one build: build, the corpus and unit tests, then a mutation check
# (the E7 check removed in source) that must turn the prefix-sum test red. Run from anywhere; restores the source.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
# WJ_BUILD_WRAPPER: an optional command that runs its arguments (a shared-build gate); unset runs directly
exec ${WJ_BUILD_WRAPPER:-} sh -c '
  set -u
  cd "$1" || exit 2
  F=src/interpreter/resolved/jit/offload.rs
  cargo build --bin wj || exit 10
  cargo test --lib offload || exit 11
  cargo test --test all -- gpu_offload_a0 || exit 12
  # Mutation: drop the E7 check (debug-build mutants are covered by the tests above; this one edits the source).
  cp "$F" "$F.orig"
  trap "mv \"$F.orig\" \"$F\"" EXIT
  sed -i.bak "s/if !mutant(self.it, \"gpunoe7\") {/if false {/" "$F" && rm -f "$F.bak"
  grep -q "if false {" "$F" || { echo "MUTATION NOT APPLIED"; exit 13; }
  if cargo test --test all -- gpu_offload_a0_test::refused_loops_name_their_rule; then
    echo "MUTATION SURVIVED: the corpus does not catch a missing E7 check"; exit 14
  fi
  echo "mutation killed: without E7 the prefix sum is no longer refused"
  mv "$F.orig" "$F"; trap - EXIT
  cargo build --bin wj || exit 15
  echo "VERIFY offload-a0: OK"
' sh "$HERE"
