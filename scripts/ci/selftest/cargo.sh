#!/bin/sh
# fake cargo: `... -- --list` prints $FAKE_TESTS as `name: test`; a run prints one line per test containing any filter argument
# (a failing test: FAKE_FAIL=NAME); `mutants` prints "$FAKE_MUTANTS mutants tested".
case "$*" in
*mutants*) echo "${FAKE_MUTANTS:-0} mutants tested in 1m: 0 missed"; exit 0 ;;
esac
if echo "$*" | grep -q -- "--list"; then
    sed 's/$/: test/' "$FAKE_TESTS"; echo; echo "$(wc -l < "$FAKE_TESTS" | tr -d ' ') tests, 0 benchmarks"; exit 0
fi
n=0; fail=0
while read -r t; do
    hit=0
    for f in "$@"; do
        case "$f" in -*|test) ;; *) case "$t" in *"$f"*) hit=1 ;; esac ;; esac
    done
    [ $hit = 1 ] || continue
    if [ -n "${FAKE_FAIL:-}" ] && [ "$t" = "$FAKE_FAIL" ]; then echo "test $t ... FAILED"; fail=$((fail+1)); else echo "test $t ... ok"; n=$((n+1)); fi
done < "$FAKE_TESTS"
echo "test result: ok. $n passed; $fail failed; 0 ignored; 0 measured; 0 filtered out"
[ $fail = 0 ] || exit 101
