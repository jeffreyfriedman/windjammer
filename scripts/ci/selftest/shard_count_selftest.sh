#!/bin/sh
# Must-fail fixture for shard.wj's count cross-check (t-072eb5). Run from the repo root:
#   WJ=path/to/wj sh scripts/ci/selftest/shard_count_selftest.sh
# logs/disagree.log: cargo's summary says 6 passed / 2 failed, but two result lines are glued to child output, so the per-test
# tally holds 5 ok / 1 FAILED (the shard-5 shape of control run 49456085594). shard.wj --check-log must exit 1 and name the mismatch.
# logs/agree.log: the same run with intact lines; it must exit 0.
WJ=${WJ:-wj}
D=$(dirname "$0")/logs
chk() { "$WJ" run --interpret --allow process --allow fs.read --allow fs.write --allow env.read scripts/ci/shard.wj -- --check-log "$1" 2>&1; }
fail=0
out=$(chk "$D/disagree.log"); rc=$?
echo "$out" | grep "FAIL: COUNT MISMATCH"
if [ $rc = 1 ] && echo "$out" | grep -q "COUNT MISMATCH log: cargo says 2 failed, the per-test tally has 1 FAILED" && echo "$out" | grep -q "failures list names b::t7"; then
    echo "PASS disagree.log fails the shard (rc 1)"
else echo "FAIL disagree.log: rc=$rc, expected 1 with COUNT MISMATCH lines"; fail=1; fi
out=$(chk "$D/agree.log"); rc=$?
if [ $rc = 0 ] && echo "$out" | grep -q "count check ok"; then echo "PASS agree.log passes (rc 0)"
else echo "FAIL agree.log: rc=$rc"; echo "$out"; fail=1; fi
exit $fail
