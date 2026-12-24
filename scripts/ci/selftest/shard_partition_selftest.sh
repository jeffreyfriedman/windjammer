#!/bin/sh
# Must-fail fixture for shard.wj's exact partition: every listed test is in the `expected` set of exactly one suite shard.
# Run from the repo root:  WJ=path/to/wj sh scripts/ci/selftest/shard_partition_selftest.sh [NAMES_FILE N]
# Default: partition/overlap.txt over 3 shards. libtest filters are substrings, so the filter `a_test::` also selects every test of `bug_a_test`;
# before the family bucketing those tests were expected by two shards. NAMES_FILE N checks any listed set (one test name per line), for example
# the whole listed set of a real run (8460 names, 8 shards), and prints the sum of the per-shard expected counts.
WJ=${WJ:-wj}
D=$(dirname "$0")
T=${TMPDIR:-/tmp}/shard-partition.$$
mkdir -p "$T/fake" && trap 'rm -rf "$T"' EXIT
cp "$D/cargo.sh" "$T/fake/cargo.sh"
names=${1:-$D/partition/overlap.txt}; n=${2:-3}
cp "$names" "$T/fake/tests.txt"
total=$(grep -c . "$T/fake/tests.txt")
k=0
: > "$T/all.txt"
while [ "$k" -lt "$n" ]; do
    (cd "$T" && FAKE_TESTS="$T/fake/tests.txt" FAKE_FAIL='' FAKE_MUTANTS=0 "$WJ" run --interpret --allow process --allow fs.read --allow fs.write --allow env.read \
        "$OLDPWD/scripts/ci/shard.wj" --kind suite --shard "$k" --of "$n" --os ubuntu-latest --out "$T/s$k.json" \
        --cargo "sh $T/fake/cargo.sh" --tested-sha abc >/dev/null 2>&1)
    jq -r '.expected[]' "$T/s$k.json" 2>/dev/null | grep -v '^step::' >> "$T/all.txt"
    k=$((k + 1))
done
sum=$(grep -c . "$T/all.txt")
dups=$(sort "$T/all.txt" | uniq -d | wc -l | tr -d ' ')
missing=$(sort -u "$T/fake/tests.txt" | comm -23 - "$(sort -u "$T/all.txt" > "$T/u.txt"; echo "$T/u.txt")" | wc -l | tr -d ' ')
echo "listed $total tests, per-shard expected sum $sum, tests in more than one shard $dups, tests in none $missing"
# aggregate.sh must call a test expected by two shards a problem, even when the union is complete (fake records: shard 1 repeats a_test::y)
mkdir -p "$T/agg/s0" "$T/agg/s1"
jq -n '{include:[{os:"ubuntu-latest",shard:0},{os:"ubuntu-latest",shard:1}]}' > "$T/agg/m.json"
rec() { jq -n --argjson k "$1" --argjson e "$2" '{tested_sha:"abc",os:"ubuntu-latest",kind:"suite",shard:$k,of:2,listed_total:2,duplicate_names:[],expected:$e,executed:$e,ignored_names:[],ran:{ok:($e|length),failed:0,ignored:0,passed_lines:($e|length)}}'; }
rec 0 '["a_test::x","a_test::y"]' > "$T/agg/s0/shard.json"
rec 1 '["a_test::y"]' > "$T/agg/s1/shard.json"
agg=$(sh "$D/../aggregate.sh" "$T/agg/m.json" "$T/agg" abc 2>&1 | jq -r '.problems[]' | grep -c 'more than one shard')
rec 1 '[]' | jq '.ran.ok=1|.ran.passed_lines=1' > "$T/agg/s1/shard.json"
aggok=$(sh "$D/../aggregate.sh" "$T/agg/m.json" "$T/agg" abc 2>&1 | jq -r '.problems[]' | grep -c 'more than one shard')
echo "aggregate: doubled test flagged $agg time(s), clean records flagged $aggok time(s)"
if [ "$agg" != 1 ] || [ "$aggok" != 0 ]; then echo "FAIL aggregate.sh does not flag a test expected by two shards"; exit 1; fi
if [ "$sum" = "$total" ] && [ "$dups" = 0 ] && [ "$missing" = 0 ]; then echo "PASS every test is in exactly one shard"; exit 0; fi
echo "FAIL a test is in two shards or in none"; exit 1
