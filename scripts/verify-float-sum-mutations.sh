#!/bin/sh
# Mutation checks for the std float `sum()` (crates/windjammer-runtime/src/float_sum.rs, the one source the interpreter
# and the compiled program share): each mutation plants a naive sum in the shared helper and the float sum tests must
# then fail on their assertions. Run from the repository root (through the build slot on shared machines). Prints one
# line per mutation and exits non-zero if any mutation survives or does not apply.
set -u
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
. "$SCRIPT_DIR/lib/test-count.sh"
TMPF=$(mktemp "${TMPDIR:-/tmp}/float-sum-mut.XXXXXX") || exit 2
F=crates/windjammer-runtime/src/float_sum.rs
survivors=0
notrun=0
# mutate FILE PERL-SUBSTITUTION CARGO-TEST-ARGS... : apply, run, restore; the tests must fail.
mutate() {
    file=$1; expr=$2; shift 2
    cp "$file" "$file.mutbak" || exit 2
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.mutbak"; then
        echo "NOT APPLIED  $file  $expr"
        mv "$file.mutbak" "$file"; survivors=$((survivors + 1)); return
    fi
    if cargo test -q "$@" >"$TMPF" 2>&1; then
        if [ "$(tc_sum "$TMPF")" -eq 0 ]; then
            echo "NOT RUN (no test matched)  $file  $expr  ($*)"; notrun=$((notrun + 1))
        else
            echo "SURVIVED     $file  $expr  ($*)"; survivors=$((survivors + 1))
        fi
    elif grep -q 'panicked at' "$TMPF"; then
        echo "killed       $file  $expr  ($*)"
        grep -E '^    float_sum|panicked at|got `' "$TMPF" | head -8 | sed 's/^/    /'
    else
        # a build error is not a kill: the mutant must compile and the assertions must catch it
        echo "BUILD FAILED $file  $expr  ($*)"; tail -20 "$TMPF"; survivors=$((survivors + 1))
    fi
    mv "$file.mutbak" "$file"
}
trap 'rm -f "$TMPF"; [ -e "$F.mutbak" ] && mv "$F.mutbak" "$F"' EXIT INT TERM
TESTS="--release --test all -- float_sum"
# f64: plain left-to-right addition in the shared helper
mutate $F 's/(pub struct F64Sum \{\n)/$1    naive: f64,\n/; s/F64Sum \{ exact: Exact::new\(\)/F64Sum { naive: -0.0, exact: Exact::new()/; s/(pub fn add\(&mut self, x: f64\) \{\n)/$1        self.naive += x;\n/; s/(pub fn finish\(&self\) -> f64 \{\n)/$1        return self.naive;\n/' $TESTS
# f32: accumulation in f64 and one cast at the end (two roundings)
mutate $F 's/(pub struct F32Sum \{\n)/$1    naive: f64,\n/; s/F32Sum \{ exact: Exact::new\(\)/F32Sum { naive: -0.0, exact: Exact::new()/; s/(pub fn add\(&mut self, x: f32\) \{\n)/$1        self.naive += x as f64;\n/; s/(pub fn finish\(&self\) -> f32 \{\n)/$1        return self.naive as f32;\n/' $TESTS
echo "survivors: $survivors  not run: $notrun"
[ "$survivors" -eq 0 ] || exit 1
[ "$notrun" -eq 0 ] || exit 3
