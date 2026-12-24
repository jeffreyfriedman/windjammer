#!/bin/sh
# Must-fail mutants for the GPU offload's exact lowering (design interp-gpu-offload-a1.md §5 S1). Each mutant below
# breaks one control; the named tests must then fail, and the tree is restored after every mutant.
#
#   sh scripts/verify-gpu-real-mutations.sh lower        every lowering mutant this machine can judge
#   sh scripts/verify-gpu-real-mutations.sh NAME...      only the named mutants
#
# Mutants:
#   lowernoload     the load guard dropped from the lowering's plan: killed on lavapipe (lower_exact) AND on the fake
#   lowernobarrier  products no longer pinned against contraction: killed by the fake's Contract fault
#   modeldivnaive   division without the residual step in the model: killed by the fake's Div25Ulp fault
#   lowerdivnaive   ex32_div / ex64_div replaced by the native division `ex32_ndiv` / `ex64_ndiv` alone (no residual
#                   repair): killed on any adapter by lower_exact's run over a modeled inexact native division
#                   (Native::Div25Ulp, swapped in for the helpers' `x / y`), and on a T4 at f32 by its own division too.
#   lowerdivliteral ex32_div / ex64_div replaced by the literal native division `return a / b;` (the helpers' body
#                   before the residual lowering): killed with no adapter at all by the structural test
#                   only_the_native_wrappers_divide_or_take_roots, which allows a float `/` only inside ex32_ndiv /
#                   ex64_ndiv, the wrappers the error model (kir::Native::Bounded) replaces.
#
# Device runs use the software adapter (--features software-adapter-for-tests, lavapipe in CI) unless
# WJ_REAL_GPU=1, which uses `--features device` and the real adapter. WJ_REQUIRE_GPU=1 is always set, so a missing
# adapter fails instead of skipping. Run from the repository root. Prints one line per mutant; exits 1 if a mutant
# survives, does not apply or does not compile, 3 if a run executed no tests or found no adapter, 4 on a usage error.
set -u
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
. "$SCRIPT_DIR/lib/test-count.sh"
TMPF=$(mktemp "${TMPDIR:-/tmp}/gpu-real-mut.XXXXXX") || exit 2
C=crates/wj-gpu-worker
L=$C/src/lower
survivors=0
notrun=0
if [ "${WJ_REAL_GPU:-}" = 1 ]; then DEV_FEATURES=device; else DEV_FEATURES=software-adapter-for-tests; fi

# run_kill FILE EXPR LABEL CARGO-TEST-ARGS... : apply EXPR (perl -0pi) to FILE, run the tests, restore FILE.
run_kill() {
    file=$1; expr=$2; label=$3; shift 3
    cp "$file" "$file.mutbak" || exit 2
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.mutbak"; then
        echo "NOT APPLIED  $label  $file"
        mv "$file.mutbak" "$file"; survivors=$((survivors + 1)); return
    fi
    if WJ_REQUIRE_GPU=1 cargo test -p wj-gpu-worker --locked "$@" >"$TMPF" 2>&1; then r=passed; else r=failed; fi
    # the restored file must be newer than the mutant's build, or cargo keeps using that build after this script
    mv "$file.mutbak" "$file" && touch "$file"
    # cargo ends a failed test run with "error: test failed" too: only these two forms mean that nothing was built
    if [ "$r" = failed ] && grep -qE 'could not compile|^error\[E[0-9]+\]' "$TMPF"; then
        echo "BROKEN (the mutant does not compile, which proves nothing)  $label  ($*)"; tail -20 "$TMPF"
        survivors=$((survivors + 1)); return
    fi
    # WJ_REQUIRE_GPU=1 fails on a machine without the adapter whatever the mutant does, so that is no kill
    if [ "$r" = failed ] && grep -q 'WJ_REQUIRE_GPU=1 but' "$TMPF"; then
        echo "NOT RUN (no usable adapter)  $label  ($*)"; notrun=$((notrun + 1)); return
    fi
    if [ "$r" = passed ] && [ "$(tc_sum "$TMPF")" -eq 0 ]; then
        echo "NOT RUN (no tests executed)  $label  ($*)"; notrun=$((notrun + 1)); return
    fi
    case $r in
        failed) echo "killed       $label  ($*)"; grep -E '^test .* FAILED|panicked at' "$TMPF" | head -3 ;;
        *) echo "SURVIVED     $label  ($*)"; survivors=$((survivors + 1)) ;;
    esac
}
trap 'rm -f "$TMPF"; for f in $L/*.mutbak $C/src/*.mutbak; do [ -e "$f" ] && mv "$f" "${f%.mutbak}" && touch "${f%.mutbak}"; done' EXIT INT TERM

NOLOAD='s/Op::Load\(\.\.\) \| Op::UniF\(_\) \| Op::ConstF\(_\) => LOAD,/Op::UniF(_) | Op::ConstF(_) => LOAD,/'
NOBARRIER='s/pub const BARRIER_MUL: bool = true;/pub const BARRIER_MUL: bool = false;/'
MODELDIV='s/(pub fn div\(a: F, b: F, n: Native\) -> F \{\n)/$1                if true {\n                    return ndiv(a, b, n);\n                }\n/'
DIV32='s/fn ex32_div\(a: f32, b: f32, z: u32\) -> f32 \{/fn ex32_div(a: f32, b: f32, z: u32) -> f32 {\n    return ex32_ndiv(a, b);\n}\n\nfn ex32_div_unused(a: f32, b: f32, z: u32) -> f32 {/'
LIT32='s/fn ex32_div\(a: f32, b: f32, z: u32\) -> f32 \{/fn ex32_div(a: f32, b: f32, z: u32) -> f32 {\n    return a \/ b;\n}\n\nfn ex32_div_unused(a: f32, b: f32, z: u32) -> f32 {/'
LIT64='s/fn ex64_div\(a: f64, b: f64, z: u64\) -> f64 \{/fn ex64_div(a: f64, b: f64, z: u64) -> f64 {\n    return a \/ b;\n}\n\nfn ex64_div_unused(a: f64, b: f64, z: u64) -> f64 {/'
DIV64='s/fn ex64_div\(a: f64, b: f64, z: u64\) -> f64 \{/fn ex64_div(a: f64, b: f64, z: u64) -> f64 {\n    return ex64_ndiv(a, b);\n}\n\nfn ex64_div_unused(a: f64, b: f64, z: u64) -> f64 {/'

one() {
    case $1 in
        lowernoload)
            run_kill $L/mod.rs "$NOLOAD" lowernoload --features "$DEV_FEATURES" --test lower_exact
            run_kill $L/mod.rs "$NOLOAD" lowernoload-fake --lib fake:: ;;
        lowernobarrier)
            run_kill $L/mod.rs "$NOBARRIER" lowernobarrier --lib fake:: ;;
        modeldivnaive)
            run_kill $L/model.rs "$MODELDIV" modeldivnaive --lib fake:: ;;
        lowerdivnaive)
            run_kill $L/exact.wgsl "$DIV32" lowerdivnaive-f32 --features "$DEV_FEATURES" --test lower_exact -- every_op
            run_kill $L/exact64.wgsl "$DIV64" lowerdivnaive-f64 --features "$DEV_FEATURES" --test lower_exact -- every_op ;;
        lowerdivliteral)
            run_kill $L/exact.wgsl "$LIT32" lowerdivliteral-f32 --lib lower::tests::only_the_native_wrappers
            run_kill $L/exact64.wgsl "$LIT64" lowerdivliteral-f64 --lib lower::tests::only_the_native_wrappers ;;
        *) echo "unknown mutant '$1' (lower, lowernoload, lowernobarrier, modeldivnaive, lowerdivnaive, lowerdivliteral)" >&2; exit 4 ;;
    esac
}

[ $# -gt 0 ] || { echo "usage: $0 lower | NAME..." >&2; exit 4; }
for a in "$@"; do
    if [ "$a" = lower ]; then
        for m in lowernoload lowernobarrier modeldivnaive lowerdivnaive lowerdivliteral; do one $m; done
    else
        one "$a"
    fi
done
echo "survivors: $survivors  not run: $notrun"
[ "$survivors" -eq 0 ] || exit 1
[ "$notrun" -eq 0 ] || exit 3
