#!/bin/sh
# Mutation checks for the interpreter's side of the GPU worker route (design interp-gpu-worker.md §4; sibling of
# verify-gpu-worker-mutations.sh): each mutation breaks one client-side control in src/interpreter/resolved/jit and
# the named tests must then fail. Run from the repository root (through the build slot on shared machines). The
# route tests run in the dev profile because the `gpudropcompare` mutant is a debug-build switch. Prints one line per
# mutation and exits non-zero if any mutation survives or does not apply.
set -u
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
. "$SCRIPT_DIR/lib/test-count.sh"
TMPF=$(mktemp "${TMPDIR:-/tmp}/gpu-launch-mut.XXXXXX") || exit 2
F=src/interpreter/resolved/jit/gpu_launch.rs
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
        # exit 0 with 0 tests run (tests compiled out, e.g. native Windows) proves nothing: not a survivor, not a kill
        if [ "$(tc_sum "$TMPF")" -eq 0 ]; then
            echo "NOT RUN (tests compiled out)  $file  $expr  ($*)"; notrun=$((notrun + 1))
        else
            echo "SURVIVED     $file  $expr  ($*)"; survivors=$((survivors + 1))
        fi
    else
        echo "killed       $file  $expr  ($*)"
    fi
    mv "$file.mutbak" "$file"
}
trap 'rm -f "$TMPF"; for f in src/interpreter/resolved/jit/*.mutbak src/interpreter/*.mutbak crates/*/src/*.mutbak; do [ -e "$f" ] && mv "$f" "${f%.mutbak}"; done' EXIT INT TERM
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
# residency R0, the VecBody write chokepoint (src/interpreter/vecbody.rs): every write moves the body's generation and a
# copy-on-write split is a new identity, so a device mirror keyed by (body_id, gen) is never stale
VB=src/interpreter/vecbody.rs
# resnogen: an index store does not move the generation
mutate $VB 's/(pub fn set_value\(&mut self, i: usize, x: Value\) \{\n)        self\.bump\(\);\n/$1/' --lib vecbody::tests::set_value_bumps_gen
# resrawnogen: the raw door that machine code takes its store pointer from does not move the generation
mutate $VB 's/(pub fn packed_mut\(&mut self\) -> Option<&mut Packed> \{\n(?:[^\n]*\n){3})        self\.bump\(\);\n/$1/' --lib resolved::jit::rt::tests::packed_set_bumps_gen_when_it_hands_out_the_pointer
# resclonekeep: a clone keeps its source's id
mutate $VB 's/VecBody::of\(self\.repr\.clone\(\)\)/VecBody { repr: self.repr.clone(), id: self.id.clone(), gen: self.gen }/' --lib vecbody::tests::clone_gets_a_fresh_id
# residency R3 (design interp-offload-residency-readback.md)
RES=src/interpreter/resolved/jit/gpu_residency.rs
# rescommitcurrent: a flagged launch's mirrors are marked current
mutate $F 's/(if p\.flagged \{\n)/$1        current(it, b, \&p.gpu);\n/' $ROUTE
# resnorelease: a dropped vector's mirror is never released
mutate $RES 's/t\.release\(&id\);/let _ = (t, id);/' --lib gpu_residency
# resnoevict: the table admits past its budget
mutate crates/wj-lane-kernel/src/resident.rs 's/self\.evict_down_to\(self\.budget - shape\.bytes\);\n//' --lib gpu_residency
# resdeadlineshort: a job asks for less than the worker's cap
mutate $F 's/wj_gpu_worker::caps::Caps::default\(\)\.max_job_ms as u32/5000/' --lib gpu_launch::tests
echo "survivors: $survivors  not run: $notrun"
[ "$survivors" -eq 0 ] || exit 1
# a mutant that never ran is not a pass: exit 3 so a gate cannot mistake "tests compiled out" for success
[ "$notrun" -eq 0 ] || exit 3
