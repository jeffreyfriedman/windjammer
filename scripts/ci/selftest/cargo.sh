#!/bin/sh
# Result formats are libtest's real ones (captured from a test crate on rustc nightly 2026-09 with --logfile):
#   FAKE_FAIL=NAME      plain failure: stdout `test NAME ... FAILED`, logfile `failed NAME`
#   FAKE_FAIL_SP=NAME   should_panic that did not panic: stdout `test NAME - should panic ... FAILED`, logfile `failed: test did not panic as expected at x.rs:1:1 NAME`
#   FAKE_FAIL_MSG=NAME  wrong panic message: logfile `failed: panic did not contain expected string` + 2 continuation lines ending `... NAME`
#   FAKE_FAIL_TL=NAME   time limit (libtest --ensure-time): logfile `failed (time limit exceeded) NAME <0.401s>`, stdout `test NAME ... FAILED (time limit exceeded) <0.401s>`
#   FAKE_IGNORE=NAME    `#[ignore = "needs gpu"]`: stdout `test NAME ... ignored, needs gpu`, logfile `ignored: needs gpu NAME`
#   FAKE_NESTED_RESULT=1 the failure replay holds a nested program's full `test result: ok. 3 passed; ...` line
#   FAKE_NESTED_RUNNING=1 as FAKE_NESTED_RESULT, and the replay also holds the nested program's `Running` / `Doc-tests` headers after its summary
#   FAKE_NESTED_FAILLIST=1 the failure replay holds a nested program's own failure report: `failures:`, its replay, and its
#                       closing `failures:` list naming nested::bad (no such test in this binary)
#   FAKE_PHANTOM_FAIL=1 a child program's output puts a look-alike `test phantom::child ... FAILED` line on stdout (no such test fails)
#   FAKE_ONLY_TARGET=1  FAKE_FAIL* / FAKE_IGNORE apply to `--test TARGET` / `--lib` runs only, not to the `all` binary
#   FAKE_EXIT101=1      cargo exits 101 with no failed test at all
# fake cargo: `... -- --list` prints $FAKE_TESTS as `name: test`; a run prints one line per test containing any filter argument
# FAKE_LIST_DUP=NAME: `--list` prints NAME once more (a doubled #[test] attribute); a run still prints it once
# FAKE_ARGS_LOG=FILE: every test run appends its arguments; FAKE_FAIL_RUN=N with FAKE_COUNTER=FILE: FAKE_FAIL fails on the Nth run only (a flake);
# FAKE_NOBLOCK=1: the failure prints no `---- NAME stdout ----` block, as libtest does for empty captured output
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
    if echo "$*" | grep -q -- "--lib"; then grep -F -- "$flt" "$FAKE_TESTS" | sed "s/\$/: test/"; elif [ -n "$tgt" ] && [ "$tgt" != all ]; then grep "^$tgt::" "$FAKE_TESTS" | sed "s/\$/: test/"; else sed "s/\$/: test/" "$FAKE_TESTS"; fi; [ -z "${FAKE_LIST_DUP:-}" ] || echo "$FAKE_LIST_DUP: test"; echo; echo "$(wc -l < "$FAKE_TESTS" | tr -d " ") tests, 0 benchmarks"; exit 0
fi
echo "$*" >> "${FAKE_ARGS_LOG:-/dev/null}"
runno=1
if [ -n "${FAKE_COUNTER:-}" ]; then runno=$(( $(cat "$FAKE_COUNTER" 2>/dev/null || echo 0) + 1 )); echo "$runno" > "$FAKE_COUNTER"; fi
if [ -n "${FAKE_FAIL_RUN:-}" ] && [ "$runno" != "$FAKE_FAIL_RUN" ]; then FAKE_FAIL=""; fi
# libtest's --logfile PATH: `ok|failed NAME` per test, a second channel that survives fd 1 being swapped (FAKE_NO_LOGFILE=1: absent)
lf=""; prev=""
for a in "$@"; do [ "$prev" = "--logfile" ] && lf=$a; prev=$a; done
[ -n "$lf" ] && [ -z "${FAKE_NO_LOGFILE:-}" ] && : > "$lf"
# FAKE_DROP_STDOUT=N: the last N result lines never reach stdout (what silenced() does to lines written while fd 1 is /dev/null)
buf=${TMPDIR:-/tmp}/fake-cargo-out.$$
: > "$buf"
n=0; fail=0; ign=0; fails=""
apply=1
if [ -n "${FAKE_ONLY_TARGET:-}" ]; then case " $* " in *" --test all "*) apply=0 ;; esac; fi
while read -r t; do
    hit=0
    for f in "$@"; do
        case "$f" in -*|test) ;; *) case "$t" in *"$f"*) hit=1 ;; esac ;; esac
    done
    [ $hit = 1 ] || continue
    lw() { [ -n "$lf" ] && [ -z "${FAKE_NO_LOGFILE:-}" ] && printf '%s\n' "$1" >> "$lf"; return 0; }
    if [ -n "${FAKE_FAIL:-}" ] && [ "$t" = "$FAKE_FAIL" ] && [ $apply = 1 ]; then
        echo "test $t ... FAILED" >> "$buf"; lw "failed $t"; fail=$((fail+1)); fails="$fails $t"
    elif [ -n "${FAKE_FAIL_SP:-}" ] && [ "$t" = "$FAKE_FAIL_SP" ] && [ $apply = 1 ]; then
        echo "test $t - should panic ... FAILED" >> "$buf"; lw "failed: test did not panic as expected at x.rs:1:1 $t"; fail=$((fail+1)); fails="$fails $t"
    elif [ -n "${FAKE_FAIL_MSG:-}" ] && [ "$t" = "$FAKE_FAIL_MSG" ] && [ $apply = 1 ]; then
        echo "test $t - should panic ... FAILED" >> "$buf"
        lw "failed: panic did not contain expected string
      panic message: \"other\"
 expected substring: \"boom\" $t"; fail=$((fail+1)); fails="$fails $t"
    elif [ -n "${FAKE_FAIL_TL:-}" ] && [ "$t" = "$FAKE_FAIL_TL" ] && [ $apply = 1 ]; then
        echo "test $t ... FAILED (time limit exceeded) <0.401s>" >> "$buf"; lw "failed (time limit exceeded) $t <0.401s>"; fail=$((fail+1)); fails="$fails $t"
    elif [ -n "${FAKE_IGNORE:-}" ] && [ "$t" = "$FAKE_IGNORE" ] && [ $apply = 1 ]; then
        echo "test $t ... ignored, needs gpu" >> "$buf"; lw "ignored: needs gpu $t"; ign=$((ign+1))
    else
        echo "test $t ... ok" >> "$buf"; lw "ok $t"; n=$((n+1))
    fi
done < "$FAKE_TESTS"
total=$(wc -l < "$buf" | tr -d ' ')
head -n "$((total - ${FAKE_DROP_STDOUT:-0}))" "$buf"
[ -z "${FAKE_PHANTOM_FAIL:-}" ] || echo "test phantom::child ... FAILED"
# FAKE_DUP_STDOUT=N: the first result line is printed N more times (a nested program's inherited fd 1 repeating a test's line)
d=0; while [ "$d" -lt "${FAKE_DUP_STDOUT:-0}" ]; do head -n 1 "$buf"; d=$((d+1)); done
rm -f "$buf"
if [ $fail != 0 ]; then
    # what libtest replays for a failed test: its captured output, which may itself hold result lines of nested programs
    nested=""
    [ -n "${FAKE_NESTED_RESULT:-}" ] && nested="test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
    [ -n "${FAKE_NESTED_RUNNING:-}" ] && nested="test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
     Running tests/nested.rs (target/release/deps/nested-0123456789abcdef)
   Doc-tests nested"
    [ -n "${FAKE_NESTED_FAILLIST:-}" ] && nested="${nested:+$nested
}test nested::bad ... FAILED

failures:

---- nested::bad stdout ----
nested assertion failed

failures:
    nested::bad

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out"
    if [ "${FAKE_NOBLOCK:-}" = 1 ]; then printf "\nfailures:\n"; else
    printf "\nfailures:\n\n---- %s stdout ----\ntest nested::proj_case ... ok\n%s\ntest result: ok. 4 passed; 0 failed (interpreted, no cargo)\n\nfailures:\n" "${fails# }" "$nested"; fi
    for f in $fails; do printf "    %s\n" "$f"; done
    echo
fi
res=ok; [ $fail = 0 ] || res=FAILED
echo "test result: $res. $n passed; $fail failed; $ign ignored; 0 measured; 0 filtered out"
[ -z "${FAKE_EXIT101:-}" ] || exit 101
[ $fail = 0 ] || exit 101
