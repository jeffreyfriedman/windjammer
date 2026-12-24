#!/bin/sh
# Must-fail fixture for clippy-ratchet.sh without jq. Run from the repo root:
#   WJ=path/to/wj sh scripts/ci/selftest/clippy_ratchet_selftest.sh
# logs/clippy_planted.json holds one error-level diagnostic of a lint that no baseline lists (baseline 0): the ratchet must exit 1
# and name the lint with its primary span (src/a.rs:3:5, not the secondary span). logs/clippy_clean.json holds only a warning:
# the ratchet must exit 0. PATH has no jq here, so a pass also shows that the check needs none.
WJ=${WJ:-wj}
export WJ
D=scripts/ci/selftest/logs
fail=0
nojq=$(mktemp -d); trap 'rm -rf "$nojq"' EXIT
for t in bash sh uname mktemp rm cp cut sort uniq awk tr sed cat dirname; do p=$(command -v $t) && ln -s "$p" "$nojq/$t"; done
run() { PATH="$nojq" "$BASH_BIN" scripts/ci/clippy-ratchet.sh --os linux --from "$1" 2>&1; }
BASH_BIN=$(command -v bash)
out=$(run $D/clippy_planted.json); rc=$?
if [ $rc = 1 ] && echo "$out" | grep -q "clippy::planted_new_lint_t_b276b1 rose to 1 (baseline 0" && echo "$out" | grep -q "src/a.rs:3:5"; then
    echo "PASS a planted new lint fails the ratchet (rc 1)"
else echo "FAIL planted: rc=$rc, expected 1"; echo "$out"; fail=1; fi
out=$(run $D/clippy_clean.json); rc=$?
if [ $rc = 0 ] && echo "$out" | grep -q "clippy-ratchet: ok on linux (0 diagnostics"; then echo "PASS a log with no error diagnostic passes (rc 0)"
else echo "FAIL clean: rc=$rc"; echo "$out"; fail=1; fi
exit $fail
