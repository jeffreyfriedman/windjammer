#!/bin/sh
# Mutation checks for the wj-kir gates. Each mutant plants one bug; the named test must then go red BY ITS OWN
# ASSERTION (not by a compile error), and the file is restored afterwards. Before planting, the same test runs
# unmutated and must be green and must have executed at least one test, so a gate that is red for any other reason,
# or runs nothing, cannot pass this script.
#   One mutant per `validate` rule removes that rule (its check always passes); validate_rule_<rule> must go red.
#   The printer mutant drops the scope of an atomic from the text; a text_ test must go red.
#   sh scripts/verify-kir-mutations.sh             every mutant, then a summary (exit 1 if any survives)
#   sh scripts/verify-kir-mutations.sh ID...       only the named mutants (rule names, or print-atomic-scope)
#   sh scripts/verify-kir-mutations.sh --list      the mutant ids
#   sh scripts/verify-kir-mutations.sh --self-test run two mutants back to back; both must be reported "killed" (this
#                                                  catches a misread kill and a stale-binary restore) and every file restored
# Run from anywhere; it works in the repository root that holds it. Through the build slot on shared machines.
set -u
cd "$(dirname "$0")/.." || exit 2
. scripts/lib/test-count.sh
C=crates/wj-kir
LOG=$(mktemp "${TMPDIR:-/tmp}/wj-kir-mut.XXXXXX") || exit 2
bad=0
# restore FILE: put the original back AND give it a fresh mtime, so cargo never reuses the mutant's build.
restore() { mv "$1.mutbak" "$1" && touch "$1"; }
trap 'rm -f "$LOG"; for f in $C/src/*.rs; do [ -e "$f.mutbak" ] && restore "$f"; done' EXIT INT TERM

run_tests() { cargo test -p wj-kir --locked "$@" >"$LOG" 2>&1; }

# mutant ID FILE PERL-EXPRESSION EXPECT-TEST TEST-ARGS...
mutant() {
    id=$1; file=$2; expr=$3; expect=$4; shift 4
    if ! run_tests "$@"; then
        echo "BASELINE RED  $id: the unmutated test already fails"; tail -20 "$LOG"; bad=$((bad + 1)); return
    fi
    if ! tc_require "$LOG" >/dev/null 2>&1; then
        echo "NOT RUN       $id: the unmutated filter ran 0 tests ($*)"; bad=$((bad + 1)); return
    fi
    cp "$file" "$file.mutbak" || exit 2
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.mutbak"; then
        echo "NOT APPLIED   $id: $file did not change"; restore "$file"; bad=$((bad + 1)); return
    fi
    if run_tests "$@"; then r=green; else r=red; fi
    restore "$file"
    if [ "$r" = green ]; then
        echo "SURVIVED      $id: $expect stayed green with the bug planted"; bad=$((bad + 1)); return
    fi
    if grep -qE 'could not compile|^error\[E[0-9]+\]' "$LOG"; then
        echo "COMPILE ERROR $id: red because the mutant does not compile, not because $expect failed"; bad=$((bad + 1)); return
    fi
    if ! grep -qE "^test $expect .*FAILED" "$LOG"; then
        echo "WRONG TEST    $id: red, but $expect is not among the failures"; bad=$((bad + 1)); return
    fi
    echo "killed        $id: $expect"
}

# The rule names, read from the rules! table in validate.rs, so a new rule gets its mutant without editing this file.
rule_names() { sed -n 's/^ *[A-Za-z]* = "\([a-z-]*\)",$/\1/p' $C/src/validate.rs; }

# rule_mutant NAME: every check of that rule always passes.
rule_mutant() {
    variant=$(sed -n "s/^ *\([A-Za-z]*\) = \"$1\",$/\1/p" $C/src/validate.rs)
    [ -n "$variant" ] || { echo "unknown rule $1" >&2; exit 2; }
    test_name="validate_rule_$(echo "$1" | tr - _)"
    mutant "$1" $C/src/validate.rs "s/ensure\\(\\s*Rule::$variant,(\\s*)/ensure(Rule::$variant,\${1}true || /g" \
        "$test_name" --test validate -- --exact "$test_name"
}

print_mutant() {
    # The printer drops the scope of an atomic read-modify-write.
    mutant print-atomic-scope $C/src/print.rs 's/let atomic_scope = name\(names::SCOPES, scope\);/let atomic_scope = { let _ = scope; "" };/' \
        text_atomics_keep_their_scope_and_ordering --test text -- --exact text_atomics_keep_their_scope_and_ordering
}

run_ids() {
    for id in "$@"; do
        if [ "$id" = print-atomic-scope ]; then print_mutant; else rule_mutant "$id"; fi
    done
}

IDS="$(rule_names | tr '\n' ' ')print-atomic-scope"
if [ "${1:-}" = "--list" ]; then echo "$IDS"; exit 0; fi
if [ "${1:-}" = "--self-test" ]; then
    before=$(cat $C/src/*.rs | cksum)
    out=$(sh "$0" ordering print-atomic-scope 2>&1); rc=$?
    after=$(cat $C/src/*.rs | cksum)
    echo "$out"
    for id in ordering print-atomic-scope; do
        echo "$out" | grep -q "^killed  *$id:" || { echo "self-test FAILED: $id was not reported killed"; exit 1; }
    done
    [ "$rc" -eq 0 ] || { echo "self-test FAILED: exit $rc"; exit 1; }
    [ "$before" = "$after" ] || { echo "self-test FAILED: a mutated file was not restored"; exit 1; }
    echo "self-test ok: two mutants killed back to back, files restored"
    exit 0
fi
[ -n "$(rule_names)" ] || { echo "no rules found in $C/src/validate.rs" >&2; exit 2; }
if [ "$#" -eq 0 ]; then
    # shellcheck disable=SC2086
    set -- $IDS
fi
for w in "$@"; do case " $IDS " in *" $w "*) ;; *) echo "unknown mutant id: $w (ids: $IDS)" >&2; exit 2 ;; esac; done
run_ids "$@"
if [ "$bad" -ne 0 ]; then echo "wj-kir mutations: $bad problem(s)"; exit 1; fi
echo "wj-kir mutations: every mutant killed ($# mutants)"
