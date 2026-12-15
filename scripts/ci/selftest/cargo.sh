#!/bin/sh
# fake cargo: `... -- --list` prints $FAKE_TESTS as `name: test`; a run prints one line per test containing any filter argument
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
# libtest's --logfile PATH: `ok|failed NAME` per test, a second channel that survives fd 1 being swapped (FAKE_NO_LOGFILE=1: absent)
lf=""; prev=""
for a in "$@"; do [ "$prev" = "--logfile" ] && lf=$a; prev=$a; done
[ -n "$lf" ] && [ -z "${FAKE_NO_LOGFILE:-}" ] && : > "$lf"
# FAKE_DROP_STDOUT=N: the last N result lines never reach stdout (what silenced() does to lines written while fd 1 is /dev/null)
buf=${TMPDIR:-/tmp}/fake-cargo-out.$$
: > "$buf"
n=0; fail=0
while read -r t; do
    hit=0
    for f in "$@"; do
        case "$f" in -*|test) ;; *) case "$t" in *"$f"*) hit=1 ;; esac ;; esac
    done
    [ $hit = 1 ] || continue
    if [ -n "${FAKE_FAIL:-}" ] && [ "$t" = "$FAKE_FAIL" ]; then echo "test $t ... FAILED" >> "$buf"; v=failed; fail=$((fail+1)); else echo "test $t ... ok" >> "$buf"; v=ok; n=$((n+1)); fi
    [ -n "$lf" ] && [ -z "${FAKE_NO_LOGFILE:-}" ] && echo "$v $t" >> "$lf"
done < "$FAKE_TESTS"
total=$(wc -l < "$buf" | tr -d ' ')
head -n "$((total - ${FAKE_DROP_STDOUT:-0}))" "$buf"
# FAKE_DUP_STDOUT=N: the first result line is printed N more times (a nested program's inherited fd 1 repeating a test's line)
d=0; while [ "$d" -lt "${FAKE_DUP_STDOUT:-0}" ]; do head -n 1 "$buf"; d=$((d+1)); done
rm -f "$buf"
if [ $fail != 0 ]; then
    # what libtest replays for a failed test: its captured output, which may itself hold result lines of nested programs
    printf "\nfailures:\n\n---- %s stdout ----\ntest nested::proj_case ... ok\ntest result: ok. 4 passed; 0 failed (interpreted, no cargo)\n\nfailures:\n    %s\n\n" "$FAKE_FAIL" "$FAKE_FAIL"
fi
echo "test result: ok. $n passed; $fail failed; 0 ignored; 0 measured; 0 filtered out"
[ $fail = 0 ] || exit 101
