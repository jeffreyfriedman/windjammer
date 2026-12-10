#!/bin/sh
# fake cargo (FAKE_ARGS_LOG=FILE: every test run appends its arguments; FAKE_FAIL_RUN=N with FAKE_COUNTER=FILE: FAKE_FAIL fails on the Nth
# run only (a flake); FAKE_NOBLOCK=1: the failure prints no `---- NAME stdout ----` block, as libtest does for empty captured output): `... -- --list` prints $FAKE_TESTS as `name: test`; a run prints one line per test containing any filter argument
# (a failing test: FAKE_FAIL=NAME); `mutants` prints "$FAKE_MUTANTS mutants tested".
case "$*" in
*mutants*) echo "${FAKE_MUTANTS:-0} mutants tested in 1m: 0 missed"; exit 0 ;;
esac
# FAKE_BUILD_FAIL=TARGET: `--test TARGET` does not build (exit 101, nothing on stdout)
case " $* " in *" --test ${FAKE_BUILD_FAIL:-@@} "*) echo "error: could not compile" >&2; exit 101 ;; esac
if echo "$*" | grep -q -- "--list"; then
    tgt=""; prev=""
    for a in "$@"; do [ "$prev" = "--test" ] && tgt=$a; prev=$a; done
    flt=""; seen=0
    for a in "$@"; do if [ "$seen" = 1 ]; then case "$a" in -*) ;; *) flt=$a ;; esac; fi; [ "$a" = "--list" ] && seen=1; done
    if echo "$*" | grep -q -- "--lib"; then grep -F -- "$flt" "$FAKE_TESTS" | sed "s/\$/: test/"; elif [ -n "$tgt" ] && [ "$tgt" != all ]; then grep "^$tgt::" "$FAKE_TESTS" | sed "s/\$/: test/"; else sed "s/\$/: test/" "$FAKE_TESTS"; fi; echo; echo "$(wc -l < "$FAKE_TESTS" | tr -d " ") tests, 0 benchmarks"; exit 0
fi
echo "$*" >> "${FAKE_ARGS_LOG:-/dev/null}"
runno=1
if [ -n "${FAKE_COUNTER:-}" ]; then runno=$(( $(cat "$FAKE_COUNTER" 2>/dev/null || echo 0) + 1 )); echo "$runno" > "$FAKE_COUNTER"; fi
failname=${FAKE_FAIL:-}
if [ -n "${FAKE_FAIL_RUN:-}" ] && [ "$runno" != "$FAKE_FAIL_RUN" ]; then failname=""; fi
n=0; fail=0
while read -r t; do
    hit=0
    for f in "$@"; do
        case "$f" in -*|test) ;; *) case "$t" in *"$f"*) hit=1 ;; esac ;; esac
    done
    [ $hit = 1 ] || continue
    if [ -n "$failname" ] && [ "$t" = "$failname" ]; then echo "test $t ... FAILED"; fail=$((fail+1)); else echo "test $t ... ok"; n=$((n+1)); fi
done < "$FAKE_TESTS"
if [ $fail != 0 ] && [ "${FAKE_NOBLOCK:-}" = 1 ]; then
    printf "\nfailures:\n    %s\n\n" "$failname"
elif [ $fail != 0 ]; then
    # what libtest replays for a failed test: its captured output, which may itself hold result lines of nested programs
    printf "\nfailures:\n\n---- %s stdout ----\ntest nested::proj_case ... ok\ntest result: ok. 4 passed; 0 failed (interpreted, no cargo)\n\nfailures:\n    %s\n\n" "$failname" "$failname"
fi
echo "test result: ok. $n passed; $fail failed; 0 ignored; 0 measured; 0 filtered out"
[ $fail = 0 ] || exit 101
