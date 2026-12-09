#!/bin/sh
# Self-test for lib/test-count.sh (no cargo needed): fake cargo output in, exit codes out.
D=$(cd "$(dirname "$0")" && pwd)
. "$D/test-count.sh"
T=$(mktemp -d "${TMPDIR:-/tmp}/tc-selftest.XXXXXX") || exit 2
trap 'rm -rf "$T"' EXIT INT TERM
fails=0
expect() { # NAME WANT-EXIT FILE [ARGS...]
    name=$1; want=$2; f=$3; shift 3
    tc_require "$f" "$@" >"$T/out" 2>&1; got=$?
    if [ "$got" = "$want" ]; then echo "ok    $name"; else echo "FAIL  $name: exit $got, want $want"; fails=$((fails + 1)); fi
}
printf 'running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 12 filtered out\n' > "$T/zero"
printf 'running 3 tests\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out\n' > "$T/three"
printf 'test result: ok. 0 passed; 0 failed\r\ntest result: ok. 0 passed; 0 failed\r\n' > "$T/twozero"
printf 'test result: ok. 0 passed; 0 failed\ntest result: ok. 2 passed; 0 failed\n' > "$T/mixed"
: > "$T/empty"
expect "0 passed fails" 1 "$T/zero"
expect "3 passed passes" 0 "$T/three"
expect "two result lines summing to 0 fail (CRLF)" 1 "$T/twozero"
expect "0 + 2 passes" 0 "$T/mixed"
expect "no result line fails" 1 "$T/empty"
expect "--allow-empty passes" 0 "$T/zero" --allow-empty "tests compiled out"
grep -q "NOT RUN (tests compiled out)" "$T/out" || { echo "FAIL  allow-empty message"; fails=$((fails + 1)); }
[ "$(tc_sum "$T/mixed")" = 2 ] || { echo "FAIL  tc_sum mixed"; fails=$((fails + 1)); }
sh "$D/test-count.sh" "$T/zero" >/dev/null 2>&1 && { echo "FAIL  CLI mode accepted 0 tests"; fails=$((fails + 1)); }
echo "test-count selftest: $fails failure(s)"
[ "$fails" -eq 0 ]
