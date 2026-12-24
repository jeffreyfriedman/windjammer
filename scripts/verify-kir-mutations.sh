#!/bin/sh
# Mutation checks for the wj-kir gates. Each mutant plants one bug; the named test must then go red BY ITS OWN
# ASSERTION (not by a compile error), and the file is restored afterwards. Before planting, the same test runs
# unmutated and must be green and must have executed at least one test, so a gate that is red for any other reason,
# or runs nothing, cannot pass this script.
#   One mutant per `validate` rule removes that rule (its check always passes); validate_rule_<rule> must go red.
#   Branch mutants remove one way a rule can fail (one op's check, one uniformity source), so each distinct
#   rejection reason must have its own fixture <rule>.<case>.bad.kir.
#   The printer mutant drops the scope of an atomic from the text; a text_ test must go red.
#   sh scripts/verify-kir-mutations.sh             every mutant, then a summary (exit 1 if any survives)
#   sh scripts/verify-kir-mutations.sh ID...       only the named mutants (see --list)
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
# On any exit put every mutated file back. An interrupt restores too, then stops the run with 130 (it must not go on
# to the next mutant).
cleanup() { rm -f "$LOG"; for f in $C/src/*.rs; do if [ -e "$f.mutbak" ]; then restore "$f"; fi; done; }
trap cleanup EXIT
trap 'cleanup; trap - EXIT; exit 130' INT TERM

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

V=$C/src/validate.rs
# branch_mutant ID RULE PERL-EXPRESSION: one rejection reason of RULE is gone; validate_rule_<RULE> must go red.
branch_mutant() {
    test_name="validate_rule_$(echo "$2" | tr - _)"
    mutant "$1" $V "$3" "$test_name" --test validate -- --exact "$test_name"
}

# Every branch mutant id, in run order.
BRANCH_IDS="barrier-carry-uniform barrier-loop-bounds barrier-device-load barrier-if-result subgroup-reduce
subgroup-ballot subgroup-shuffle fragment-load fragment-fill fragment-mma fragment-store scope-barrier scope-atomic
ordering-fence ordering-atomic-load ordering-atomic-store stochastic-packed-int profile-reduction-int-exact"

branch() {
    case $1 in
    # Uniformity sources: a loop-carried value, loop bounds, a load from non-constant memory, an if result.
    barrier-carry-uniform) branch_mutant "$1" barrier-divergent 's/self\.define\(c\.param, \*t, false,/self.define(c.param, *t, true,/' ;;
    barrier-loop-bounds) branch_mutant "$1" barrier-divergent 's/let bounds_uniform = self\.uniform\(\*lo\) && self\.uniform\(\*hi\);/let bounds_uniform = true;/' ;;
    barrier-device-load) branch_mutant "$1" barrier-divergent 's/m\.space == Space::Constant && self\.uniform\(index\)/self.uniform(index)/' ;;
    barrier-if-result) branch_mutant "$1" barrier-divergent 's/d\.uniform = cond_uniform\s*&& then_uniform[^;]*;/d.uniform = cond_uniform;/' ;;
    # Each cooperative op checks its own control flow.
    subgroup-reduce) branch_mutant "$1" subgroup-divergent 's/(ensure\(Rule::ProfileReduction[^\n]*\n\s*)ensure\(Rule::SubgroupDivergent, /$1ensure(Rule::SubgroupDivergent, true || /' ;;
    subgroup-ballot) branch_mutant "$1" subgroup-divergent 's/(scalar\(Bool\)\)\?;\n\s*)ensure\(Rule::SubgroupDivergent, /$1ensure(Rule::SubgroupDivergent, true || /' ;;
    subgroup-shuffle) branch_mutant "$1" subgroup-divergent 's/(tl == scalar\(U32\)\)\?;\n\s*)ensure\(Rule::SubgroupDivergent, /$1ensure(Rule::SubgroupDivergent, true || /' ;;
    fragment-load) branch_mutant "$1" fragment-divergent 's/(self\.index_ty\(stride\)\?;\n\s*)ensure\(Rule::FragmentDivergent, /$1ensure(Rule::FragmentDivergent, true || /' ;;
    fragment-fill) branch_mutant "$1" fragment-divergent 's/(t == ty\.elem\)\?;\n\s*)ensure\(Rule::FragmentDivergent, /$1ensure(Rule::FragmentDivergent, true || /' ;;
    fragment-mma) branch_mutant "$1" fragment-divergent 's/(ensure\(Rule::ProfileMma, profile_ok\)\?;\n\s*)ensure\(Rule::FragmentDivergent, /$1ensure(Rule::FragmentDivergent, true || /' ;;
    fragment-store) branch_mutant "$1" fragment-divergent 's/(f\.elem == m\.elem\)\?;\n\s*)ensure\(Rule::FragmentDivergent, /$1ensure(Rule::FragmentDivergent, true || /' ;;
    # Rules with more than one reason.
    scope-barrier) branch_mutant "$1" scope 's/\*scope != Scope::Device/true/' ;;
    scope-atomic) branch_mutant "$1" scope 's/m\.space == Space::Device \|\| scope <= Scope::Group/true/' ;;
    ordering-fence) branch_mutant "$1" ordering 's/\*order != Order::Relaxed/true/' ;;
    ordering-atomic-load) branch_mutant "$1" ordering 's/!matches!\(order, Order::Release \| Order::AcqRel\)/true/' ;;
    ordering-atomic-store) branch_mutant "$1" ordering 's/!matches!\(order, Order::Acquire \| Order::AcqRel\)/true/' ;;
    stochastic-packed-int) branch_mutant "$1" conversion-mode 's/to\.is_int\(\) \|\| matches!\(to, I4 \| U4\)/to.is_int()/' ;;
    profile-reduction-int-exact) branch_mutant "$1" profile-reduction 's/Profile::Exact \| Profile::IntExact\);/Profile::Exact);/' ;;
    *) return 1 ;;
    esac
}

print_mutant() {
    # The printer drops the scope of an atomic read-modify-write.
    mutant print-atomic-scope $C/src/print.rs 's/let atomic_scope = name\(names::SCOPES, scope\);/let atomic_scope = { let _ = scope; "" };/' \
        text_atomics_keep_their_scope_and_ordering --test text -- --exact text_atomics_keep_their_scope_and_ordering
}

run_ids() {
    for id in "$@"; do
        if [ "$id" = print-atomic-scope ]; then print_mutant; elif ! branch "$id"; then rule_mutant "$id"; fi
    done
}

IDS="$(rule_names | tr '\n' ' ')$(echo $BRANCH_IDS) print-atomic-scope"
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
