#!/bin/sh
# Mutation checks for the wj-float gate (Tradewind S0-1). Each mutant plants one bug in one file; the named test must
# then go red BY ITS OWN ASSERTION (not by a compile error), and the file is restored afterwards.
# Before planting, the same test is run unmutated and must be green and must have executed at least one test, so
# a gate that is red for any other reason, or runs nothing, cannot pass this script.
#   sh scripts/verify-wj-float-mutations.sh             every mutant, then a summary (exit 1 if any survives)
#   sh scripts/verify-wj-float-mutations.sh ID...       only the named mutants
#   sh scripts/verify-wj-float-mutations.sh --list      the mutant ids
#   sh scripts/verify-wj-float-mutations.sh --self-test run half-away then flush-subnormals back to back; both must be
#                                                       reported "killed" and every file restored
# Run from anywhere; it works in the repository root that holds it. Through the build slot on shared machines.
set -u
cd "$(dirname "$0")/.." || exit 2
. scripts/lib/test-count.sh
C=crates/wj-float
LOG=$(mktemp "${TMPDIR:-/tmp}/wj-float-mut.XXXXXX") || exit 2
bad=0
# restore FILE: put the original back AND give it a fresh mtime, so cargo never reuses the mutant's build.
restore() { mv "$1.mutbak" "$1" && touch "$1"; }
trap 'rm -f "$LOG"; for f in $C/src/*.rs; do [ -e "$f.mutbak" ] && restore "$f"; done' EXIT INT TERM

run_tests() {
    cargo test -p wj-float --locked "$@" >"$LOG" 2>&1
}

# mutant ID FILE PERL-EXPRESSION EXPECT-TEST TEST-ARGS...
mutant() {
    id=$1; file=$2; expr=$3; expect=$4; shift 4
    if [ -n "$WANT" ] && ! echo " $WANT " | grep -q " $id "; then return; fi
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
    if ! grep -qE "^test .*$expect .*FAILED" "$LOG"; then
        echo "WRONG TEST    $id: red, but $expect is not among the failures"; bad=$((bad + 1)); return
    fi
    echo "killed        $id: $expect"
}

mutants() {
    # Required (S0-1): f32 -> f16 rounds ties half away from zero instead of to even
    mutant half-away $C/src/format.rs 's/\Q(rem == half && (sticky || kept & 1 == 1))\E/(rem == half)/' \
        f32_to_f16_every_midpoint_and_neighbor --test gate f32_to_f16_every_midpoint_and_neighbor
    # Required (S0-1): subnormal results are flushed to a signed zero
    mutant flush-subnormals $C/src/format.rs 's/(\Qlet q = e.max(self.emin()) - man;\E)/$1\n        if e < self.emin() {\n            return sign;\n        }/' \
        f16_subnormals_are_preserved --test gate f16_subnormals_are_preserved
    # Required (S0-1): bf16 add returns the f32 sum unrounded (its top half, truncated)
    mutant bf16-unrounded $C/src/bf16.rs 's/\QBf16::from_f32_result(sum)\E/Bf16((sum.to_bits() >> 16) as u16)/' \
        bf16_add_matches_reference --test gate bf16_add_matches_reference
    # A NaN operand is replaced by the default NaN instead of propagating its payload
    mutant nan-payload $C/src/format.rs 's/\Qreturn Some(self.quiet(a));\E/return Some(self.default_nan());/' \
        f16_nan_operands_propagate_first_quieted --test gate f16_nan_operands_propagate_first_quieted
    # -0 + -0 gives +0 (signed zero asserted by bits)
    mutant signed-zero $C/src/f16.rs 's/\Qif na && nb { FMT.sign_bit() }\E/if false { FMT.sign_bit() }/' \
        f16_signed_zero_results --test gate f16_signed_zero_results
    # The division remainder no longer reaches the rounding (sticky bit dropped)
    mutant div-sticky $C/src/f16.rs 's/\Qlet sticky = rem != 0;\E/let sticky = rem != rem;/' \
        f16_div_matches_reference --test gate f16_div_matches_reference
    # Stochastic rounding is biased up by one step (an exact value can move)
    mutant stochastic-bias $C/src/format.rs 's/\Q(bits as u128) < frac32\E/(bits as u128) <= frac32/' \
        f32_to_f16_stochastic_matches_reference --test gate f32_to_f16_stochastic_matches_reference
    # A converted signaling NaN keeps its quiet bit clear
    mutant nan-quiet $C/src/format.rs 's/\Q| to.quiet_bit() | moved\E/| moved/' \
        f16_widening_exhaustive --test gate f16_widening_exhaustive
}

if [ "${1:-}" = "--self-test" ]; then
    before=$(cat $C/src/*.rs | cksum)
    out=$(sh "$0" half-away flush-subnormals 2>&1); rc=$?
    after=$(cat $C/src/*.rs | cksum)
    echo "$out"
    for id in half-away flush-subnormals; do
        echo "$out" | grep -q "^killed  *$id:" || { echo "self-test FAILED: $id was not reported killed"; exit 1; }
    done
    [ "$rc" -eq 0 ] || { echo "self-test FAILED: exit $rc"; exit 1; }
    [ "$before" = "$after" ] || { echo "self-test FAILED: a mutated file was not restored"; exit 1; }
    echo "self-test ok: half-away and flush-subnormals killed back to back, files restored"
    exit 0
fi
IDS="half-away flush-subnormals bf16-unrounded nan-payload signed-zero div-sticky stochastic-bias nan-quiet"
if [ "${1:-}" = "--list" ]; then echo "$IDS"; exit 0; fi
WANT="$*"
for w in $WANT; do case " $IDS " in *" $w "*) ;; *) echo "unknown mutant id: $w (ids: $IDS)" >&2; exit 2 ;; esac; done
mutants
if [ "$bad" -ne 0 ]; then echo "wj-float mutations: $bad problem(s)"; exit 1; fi
echo "wj-float mutations: every mutant killed"
