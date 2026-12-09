#!/bin/sh
# Mutation checks for the interpreter's side of the GPU worker route (design interp-gpu-worker.md §4; sibling of
# verify-gpu-worker-mutations.sh): each mutation breaks one client-side control in src/interpreter/resolved/jit and
# the named tests must then fail. Run from the repository root (through the build slot on shared machines). The
# route tests run in the dev profile because the `gpudropcompare` mutant is a debug-build switch. Prints one line per
# mutation and exits non-zero if any mutation survives or does not apply.
# WJ_GPU_FEATURES (comma-separated cargo features, e.g. `gpu-software-for-tests`, which implies `gpu-real`) is passed to
# every `cargo test`: with it the real-device route test judges the mutants too, not only the fake-device ones.
# `verify-gpu-real-device.sh` sets it. WJ_GPU_REQUIRE_DEVICE=1 (also set by its `--require-gpu`) makes a missing
# adapter a test failure, so a mutant is never "killed" or "spared" by a skipped device test. Portable: POSIX sh, perl.
set -u
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
. "$SCRIPT_DIR/lib/test-count.sh"
TMPF=$(mktemp "${TMPDIR:-/tmp}/gpu-launch-mut.XXXXXX") || exit 2
F=src/interpreter/resolved/jit/gpu_launch.rs
survivors=0
notrun=0
# run_tests CARGO-TEST-ARGS...: cargo test with the features from WJ_GPU_FEATURES, when set; output goes to $TMPF
run_tests() {
    if [ -n "${WJ_GPU_FEATURES:-}" ]; then
        cargo test -q --features "$WJ_GPU_FEATURES" "$@" >"$TMPF" 2>&1 &
    else
        cargo test -q "$@" >"$TMPF" 2>&1 &
    fi
    # in the background and waited for, so that a TERM reaches the trap at once, not after the build ends
    cpid=$!
    wait "$cpid"; rc=$?
    cpid=
    return $rc
}
# mutate FILE PERL-SUBSTITUTION CARGO-TEST-ARGS... : apply, run, restore; the tests must fail.
mutate() {
    file=$1; expr=$2; shift 2
    cp "$file" "$file.mutbak" || exit 2
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.mutbak"; then
        echo "NOT APPLIED  $file  $expr"
        mv "$file.mutbak" "$file"; survivors=$((survivors + 1)); return
    fi
    t0=$(date +%s)
    if run_tests "$@"; then
        # exit 0 with 0 tests run (tests compiled out, e.g. native Windows) proves nothing: not a survivor, not a kill
        if [ "$(tc_sum "$TMPF")" -eq 0 ]; then
            echo "NOT RUN (tests compiled out)  $file  $expr  ($*)"; notrun=$((notrun + 1))
        else
            echo "SURVIVED     $file  $expr  ($*)  [$(( $(date +%s) - t0 )) s]"; survivors=$((survivors + 1))
        fi
    else
        echo "killed       $file  $expr  ($*)  [$(( $(date +%s) - t0 )) s]"
    fi
    mv "$file.mutbak" "$file"
}
# Safety: never leave a mutated tree behind. A leftover .mutbak means an earlier run died mid-mutation: refuse to start.
for f in src/interpreter/resolved/jit/*.mutbak; do
    if [ -e "$f" ]; then rm -f "$TMPF"; echo "refusing to start: $f exists (an earlier run was killed mid-mutation; compare it with git, then restore it)" >&2; exit 2; fi
done
# $before: the working-tree diff of the mutated directory at the start, so the end check holds on a dirty tree too
before=$(git diff -- src/interpreter/resolved/jit 2>/dev/null | cksum)
cpid=
start=$(date +%s)
restore() {
    [ -n "$cpid" ] && kill "$cpid" 2>/dev/null
    rm -f "$TMPF"
    for f in src/interpreter/resolved/jit/*.mutbak; do [ -e "$f" ] && mv "$f" "${f%.mutbak}"; done
}
# restore, then EXIT: a signal must end the script (a trap that only restores lets it go on to apply the next mutant)
trap 'restore' EXIT
trap 'restore; trap - EXIT; exit 130' INT TERM
ROUTE="--test all -- gpu_worker_route"
# the re-run lanes: restoring the pre-launch lanes after a differing re-run lane is skipped
mutate $F 's/(pub\(crate\) fn restore_all[^\r\n]*\r?\n    for \(slot, lanes\) in &pre\.lanes \{\r?\n)        edit_vec[^\r\n]*\r?\n/$1        let _ = (slot, lanes);\n/' $ROUTE
# the re-run lanes: a re-run lane always agrees
mutate $F 's/gpu\.lanes\.iter\(\)\.all\(\|\(slot, lanes\)\| read_vec/gpu.lanes.iter().all(|(slot, lanes)| true || read_vec/' $ROUTE
# the re-run lanes: none are chosen
mutate $F 's/\(0\.\.want\)\.map\(\|s\| off \+ s \* stride\)\.filter\(\|&j\| j < n\)\.collect\(\)/Vec::new()/' $ROUTE
# finding 1: a launch counts towards the full comparisons when it is made, not when its comparison agrees
mutate $F 's/    if g\.agreed\.get\(\) < FULL && !trust \{/    g.agreed.set(g.agreed.get() + 1);\n    if g.agreed.get() <= FULL \&\& !trust {/' $ROUTE
# finding 1: vectors that cannot be read compare as a pass
mutate $F 's/None => return Verdict::Unreadable,/None => {}/' --lib gpu_launch::tests
# finding 2: the entry guards are not checked
mutate $F 's/guards_hold\(k, &wire\) \{/guards_hold(k, \&wire).or(Ok::<(), (\&\x27static str, bool)>(())) {/' $ROUTE
# finding 2: the lane guard admits one past 2^24
mutate $F 's/\.abs\(\) > 1 << 24 \|\| \(last/.abs() > 1 << 24 || false \&\& (last/' --lib gpu_launch::tests
# a vector that a closure capture or a second local holds (a shared walker slot) is launched
mutate $F 's/&& Rc::strong_count\(&p\.slot\) \+ Rc::weak_count\(&p\.slot\) == 1 =>/=>/' $ROUTE
echo "survivors: $survivors  not run: $notrun; total $(( $(date +%s) - start )) s"
# the tree must be as it was before the run
after=$(git diff -- src/interpreter/resolved/jit 2>/dev/null | cksum)
if [ "$before" != "$after" ] || ls src/interpreter/resolved/jit/*.mutbak >/dev/null 2>&1; then
    echo "FAIL: the tree under src/interpreter/resolved/jit differs from its state at the start" >&2; exit 3
fi
[ "$survivors" -eq 0 ] || exit 1
# a mutant that never ran is not a pass: exit 3 so a gate cannot mistake "tests compiled out" for success
[ "$notrun" -eq 0 ] || exit 3
