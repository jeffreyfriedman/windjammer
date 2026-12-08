#!/bin/sh
# Self-test for lib/zero-test-gate.sh: planted scripts in a scratch dir, each with the verdict the gate must give.
D=$(cd "$(dirname "$0")" && pwd)
GATE=${GATE:-$D/zero-test-gate.sh}
T=$(mktemp -d "${TMPDIR:-/tmp}/ztg-selftest.XXXXXX") || exit 2
trap 'rm -rf "$T"' EXIT INT TERM
fails=0
check() { # NAME WANT(0|1) -- the planted body is on stdin
    rm -rf "$T/s"; mkdir "$T/s"; cat > "$T/s/p.sh"
    sh "$GATE" "$T/s" >"$T/out" 2>&1; got=$?
    if [ "$got" = "$2" ]; then echo "ok    $1"; else echo "FAIL  $1: gate exit $got, want $2"; fails=$((fails + 1)); fi
}
check "guarded call passes" 0 <<'X'
cargo test --test all -- a >"$L" 2>&1
tc_require "$L"
X
check "mixed file (one guarded, one not) fails" 1 <<'X'
cargo test --test all -- a >"$L" 2>&1
tc_require "$L"
cargo test --test all -- b >"$M" 2>&1
X
check "log reused by two calls, one tc_require, fails" 1 <<'X'
cargo test --test all -- one >"$L" 2>&1
cargo test --test all -- two >"$L" 2>&1
tc_require "$L"
X
check "each call guarded before the log is reused passes" 0 <<'X'
cargo test --test all -- one >"$L" 2>&1
tc_require "$L"
cargo test --test all -- two >"$L" 2>&1
tc_require "$L"
X
check "empty zero-test-ok marker fails" 1 <<'X'
cargo test --test all -- a >/dev/null 2>&1   # zero-test-ok:
X
check "zero-test-ok with a reason passes" 0 <<'X'
cargo test --test all -- a >/dev/null 2>&1   # zero-test-ok: a missing dump fails the next step
X
check "tc_require only in a comment fails" 1 <<'X'
cargo test --test all -- a >"$L" 2>&1
# tc_require "$L"
X
check "tc_require on another variable, log only in a trailing comment, fails" 1 <<'X'
cargo test --test all -- a >"$L" 2>&1
tc_require "$OTHER"   # "$L"
X
check "tc_require on a longer variable name fails" 1 <<'X'
cargo test --test all -- a >"$L" 2>&1
tc_require "$L2"
X
echo "zero-test-gate selftest: $fails failure(s)"
[ "$fails" -eq 0 ]
