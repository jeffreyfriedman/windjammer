#!/bin/sh
# verify-wj-gpu-s1-mutations.sh: ADR-0031 "Test-only surfaces" (dev-dependency surfaces exist for test entries only).
# Run from anywhere: scripts/verify-wj-gpu-s1-mutations.sh   (ONE slot2 invocation, one private cargo target)
#   On a machine without slot2 (a CI lane, a Colab runtime): sh scripts/verify-wj-gpu-s1-mutations.sh --inner
#   1. build and run the targeted tests: the entry, rust_surface, crate_host, rust_calls, interpreter deps and
#      test_runner lib suites, and the dev_dependency_surfaces_test integration module
#   2. mutation check: each row must make the named tests report "... FAILED" by assertion (a mutant that only breaks
#      the build does not count). The tree is restored after each row.
#        devdep-in-run     `Entry::sees_dev_dependencies` is always true -> a run of a program calling probe_testing
#                          is no longer refused, and its run host names the dev crate
#        testhost-release  `host_profile(Entry::Test)` is "release" -> the interpreted test host compiles the
#                          `#[cfg(debug_assertions)]` item out and the debug-assertions test fails
# Exit 0 only if 1 passes and every mutation is caught. Output ends with a one-line result.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)   # the repository root: this file lives in scripts/
if [ "${1:-}" != "--inner" ]; then
  SLOT2=${WJ_SLOT2_BIN:-}
  [ -n "$SLOT2" ] || SLOT2=$(command -v slot2.sh 2>/dev/null || true)
  if [ -z "$SLOT2" ] || [ ! -x "$SLOT2" ]; then
    echo "verify-wj-gpu-s1-mutations.sh: slot2.sh not found: set WJ_SLOT2_BIN, put it on PATH, or run with --inner where cargo may run directly" >&2
    exit 2
  fi
  export WJ_VERIFY_ROOT="$ROOT"
  exec "$SLOT2" run -k wj-gpu-s1 -- sh "$ROOT/scripts/verify-wj-gpu-s1-mutations.sh" --inner
fi

. "$ROOT/scripts/lib/test-count.sh"
cd "${WJ_VERIFY_ROOT:-$ROOT}" || exit 2
T=$(mktemp -d "${TMPDIR:-/tmp}/wj-gpu-s1.XXXXXX") || exit 2
E=src/package/entry.rs
H=src/cli/crate_host_build.rs
FILES="$E $H"
git diff --quiet -- $FILES || { echo "refusing to run: uncommitted changes in $FILES (each row restores its file)"; exit 2; }
restore() { git checkout -q -- $FILES; }
trap 'restore; rm -rf "$T"' EXIT INT TERM

fail=0
step() { echo "=== $*"; }
LIB_TESTS="package::entry package::rust_surface crate_host check::rust_calls interpreter::deps test_runner"
IT="--test all dev_dependency_surfaces_test::"

step "1. build + targeted tests"
# shellcheck disable=SC2086
cargo test --release --lib -- $LIB_TESTS >"$T/lib.log" 2>&1; tail -5 "$T/lib.log"
tc_require "$T/lib.log" && grep -q "test result: ok" "$T/lib.log" && ! grep -q "test result: FAILED" "$T/lib.log" || { echo "FAIL: lib tests"; fail=1; }
grep -q "a_run_host_never_names_a_dev_dependency_and_a_test_host_serves_its_imports" "$T/lib.log" || { echo "FAIL: the host entry tests did not run"; fail=1; }
# shellcheck disable=SC2086
cargo test --release $IT >"$T/it.log" 2>&1; tail -5 "$T/it.log"
tc_require "$T/it.log" && grep -q "test result: ok" "$T/it.log" && ! grep -q "test result: FAILED" "$T/it.log" || { echo "FAIL: dev_dependency_surfaces_test"; fail=1; }
[ "$(grep -c 'dev_dependency_surfaces_test::.* \.\.\. ok' "$T/it.log")" -eq 5 ] || { echo "FAIL: expected 5 passing dev_dependency_surfaces_test tests"; fail=1; }

# mutate NAME FILE FROM TO TARGET-ARGS EXPECT...   (every EXPECT must be among the failures, by assertion)
mutate() {
  name=$1; file=$2; from=$3; to=$4; args=$5; shift 5
  cp "$file" "$T/orig"
  perl -0pi -e 'BEGIN { $a = shift; $b = shift } s/\Q$a\E/$b/' "$from" "$to" "$file"
  if cmp -s "$file" "$T/orig"; then echo "FAIL: mutation '$name' did not apply (the source text moved)"; fail=1; return; fi
  # shellcheck disable=SC2086
  cargo test --release $args >"$T/m-$name.log" 2>&1
  caught=1
  grep -q "test result: FAILED" "$T/m-$name.log" || caught=0
  grep -q "panicked at" "$T/m-$name.log" || caught=0   # red by a failed assertion, not by a build error
  for expect in "$@"; do
    grep -q "$expect \.\.\. FAILED" "$T/m-$name.log" || { echo "  $expect did not fail"; caught=0; }
  done
  if [ "$caught" -eq 1 ]; then
    echo "caught:  $name  ($(grep -c '\.\.\. FAILED' "$T/m-$name.log") failing tests)"
  else
    echo "FAIL: mutation '$name' SURVIVED (or only broke the build); see $T/m-$name.log"; tail -5 "$T/m-$name.log"; fail=1
  fi
  cp "$T/orig" "$file"
}

step "2. mutation check"
mutate devdep-in-run $E 'self == Entry::Test
    }' 'true
    }' "$IT" \
  a_run_calling_a_dev_dependency_is_refused_naming_it \
  the_run_host_shim_never_names_the_dev_dependency_and_the_test_host_does
mutate testhost-release $H 'Entry::Test => "wj-test-host",' 'Entry::Test => "release",' "$IT" \
  interpreted_test_reaches_probe_through_the_dev_dependency_with_debug_assertions

echo "=== result: $([ "$fail" -eq 0 ] && echo PASS || echo FAIL) (wj-gpu-s1)"
[ "$fail" -eq 0 ]
