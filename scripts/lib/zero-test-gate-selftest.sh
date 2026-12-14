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
tc_require "$L" || exit 1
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
tc_require "$L" || exit 1
cargo test --test all -- two >"$L" 2>&1
tc_require "$L" || exit 1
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
check "cargo +toolchain test, unguarded, fails" 1 <<'X'
cargo +nightly test --test all -- a >"$L" 2>&1
X
check "cargo +toolchain test, guarded, passes" 0 <<'X'
cargo +nightly test --test all -- a >"$L" 2>&1
tc_require "$L" || exit 1
X
check "positional filter (cargo test foo), unguarded, fails" 1 <<'X'
cargo test foo >"$L" 2>&1
X
check "positional filter after --test all, unguarded, fails" 1 <<'X'
cargo test --release --test all compiler_tests
X
check "positional filter inside a quoted string, unguarded, fails" 1 <<'X'
test_command "x" "cargo test --release --test all verified_examples" true
X
check "cargo nextest run foo, unguarded, fails" 1 <<'X'
cargo nextest run foo >"$L" 2>&1
X
check "unfiltered cargo test (flags only) passes" 0 <<'X'
cargo test --release --test all --features cli
if cargo test --workspace --lib --quiet; then echo ok; fi
X
check "prose mentioning cargo test run is not a call" 0 <<'X'
step "no filtered cargo test run outside the helper" sh gate.sh
X
check "tc_require || true (result discarded) fails" 1 <<'X'
cargo test --test all -- a >"$L" 2>&1
tc_require "$L" || true
X
check "tc_require; true (result discarded) fails" 1 <<'X'
cargo test --test all -- a >"$L" 2>&1
tc_require "$L"; true
X
check "bare tc_require without set -e fails" 1 <<'X'
cargo test --test all -- a >"$L" 2>&1
tc_require "$L"
X
check "bare tc_require under set -e passes" 0 <<'X'
set -eu
cargo test --test all -- a >"$L" 2>&1
tc_require "$L"
X
check "if tc_require / rc=\$? usage passes" 0 <<'X'
cargo test --test all -- a >"$L" 2>&1
if ! tc_require "$L"; then exit 1; fi
cargo test --test all -- b >"$M" 2>&1
tc_require "$M"; rc=$?
X
echo "zero-test-gate selftest: $fails failure(s)"
[ "$fails" -eq 0 ]
