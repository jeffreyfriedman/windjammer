#!/bin/bash
# Self-test: test_all_examples.sh's test_command must keep going past a failing command under `set -e` (a failure
# counts toward FAILED and reaches the summary) and must fail a `cargo test` that ran 0 tests. The function is
# extracted from the script, so no cargo build runs. SCRIPT=<file> tests another copy (e.g. an older revision).
D=$(cd "$(dirname "$0")" && pwd)
SCRIPT=${SCRIPT:-$D/../test_all_examples.sh}
. "$D/test-count.sh"
fn=$(sed -n '/^test_command() {/,/^}/p' "$SCRIPT")
[ -n "$fn" ] || { echo "FAIL: test_command not found in $SCRIPT"; exit 2; }
run() { # prints PASSED/FAILED/REACHED from a fresh `set -e` shell
    bash -c 'set -e
GREEN= RED= YELLOW= NC=; PASSED=0; FAILED=0; FAILED_TESTS=()
. "$1"
'"$fn"'
cargo() { echo "test result: ok. 0 passed; 0 failed"; }
'"$2"'
echo "REACHED PASSED=$PASSED FAILED=$FAILED"' bash "$D/test-count.sh" 2>/dev/null
}
fails=0
expect() { if printf '%s' "$out" | grep -q "$2"; then echo "ok    $1"; else echo "FAIL  $1 (got: $out)"; fails=$((fails + 1)); fi; }
out=$(run x 'test_command "bad" "false"; test_command "good" "true"'); expect "failing command does not abort under set -e" "REACHED PASSED=1 FAILED=1"
out=$(run x 'test_command "zero" "cargo test foo"'); expect "cargo test with 0 tests counts as FAILED" "REACHED PASSED=0 FAILED=1"
echo "test-all-examples selftest: $fails failure(s)"
[ "$fails" -eq 0 ]
