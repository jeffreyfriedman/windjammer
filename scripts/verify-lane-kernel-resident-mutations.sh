#!/bin/sh
# Mutation checks for the resident-buffer manager (design interp-offload-residency-readback.md): each mutation below
# breaks one rule, and the named test must then fail. Run from the repository root (through the build slot on shared
# machines). Prints one line per mutation and exits non-zero if any mutation survives or does not apply.
set -u
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
. "$SCRIPT_DIR/lib/test-count.sh"
TMPF=$(mktemp "${TMPDIR:-/tmp}/lane-resident-mut.XXXXXX") || exit 2
F=crates/wj-lane-kernel/src/resident.rs
survivors=0
notrun=0
# mutate PERL-SUBSTITUTION TEST-NAME : apply, run that one test, restore. A kill is a test that ran and failed; a
# mutant that does not compile is not one.
mutate() {
    expr=$1; name=$2
    cp "$F" "$F.mutbak" || exit 2
    perl -0pi -e "$expr" "$F"
    if cmp -s "$F" "$F.mutbak"; then
        echo "NOT APPLIED  $expr"
        mv "$F.mutbak" "$F"; survivors=$((survivors + 1)); return
    fi
    if cargo test -q --release -j 4 -p wj-lane-kernel --test resident_model "$name" -- --exact >"$TMPF" 2>&1; then
        if [ "$(tc_sum "$TMPF")" -eq 0 ]; then
            echo "NOT RUN (0 tests)  $expr  ($name)"; notrun=$((notrun + 1))
        else
            echo "SURVIVED     $expr  ($name)"; survivors=$((survivors + 1))
        fi
    elif grep -q 'test result: FAILED' "$TMPF"; then
        echo "killed       $expr  ($name)"
    else
        echo "NOT RUN (build or harness error)  $expr  ($name)"; tail -20 "$TMPF"; notrun=$((notrun + 1))
    fi
    mv "$F.mutbak" "$F"
}
trap 'rm -f "$TMPF"; [ -e "$F.mutbak" ] && mv "$F.mutbak" "$F"' EXIT INT TERM
# no epoch check
mutate 's/e\.mirror\.epoch == epoch\)/e.mirror.epoch <= epoch)/' an_epoch_change_kills_every_mirror
# LRU evicts the newest
mutate 's/\.min_by_key\(\|\(_, e\)\| e\.last_use\)/.max_by_key(|(_, e)| e.last_use)/' eviction_takes_the_least_recently_used
# a hit does not count as a use
mutate 's/e\.last_use = self\.clock;/let _ = self.clock;/' a_hit_refreshes_recency
# budget off by one
mutate 's/self\.evict_down_to\(self\.budget - shape\.bytes\);/self.evict_down_to(self.budget - shape.bytes + 1);/' the_budget_is_exact_to_the_byte
# release not queued
mutate 's/self\.releases\.push\(e\.mirror\.name\);/let _ = e.mirror.name;/' a_dropped_key_queues_its_name
# coalescing drops a gap
mutate 's/r\.lo <= end \{/r.lo <= end + 1 {/' reads_merge_only_when_they_touch
# token validity ignored
mutate 's/if !current \{/if current && !current {/' a_stale_token_is_never_a_hit
# a pinned mirror is evicted
mutate 's/\.filter\(\|\(_, e\)\| !e\.mirror\.pinned\)/.filter(|(_, e)| e.last_use > 0)/' a_pinned_mirror_is_never_evicted
# admit does not take the caller's epoch
mutate 's/self\.sync_epoch\(epoch\);\n        let \(pinned_bytes/let (pinned_bytes/' admit_takes_the_device_epoch
# the device's largest buffer is ignored
mutate 's/shape\.bytes > self\.max_buffer/shape.bytes > u64::MAX/' a_mirror_over_the_largest_buffer_is_refused
# the device's mirror count is ignored
mutate 's/while self\.entries\.len\(\) >= self\.max_entries && self\.evict_oldest\(\) \{\}//' the_mirror_count_stays_within_the_devices
echo "survivors: $survivors  not run: $notrun"
[ "$survivors" -eq 0 ] || exit 1
[ "$notrun" -eq 0 ] || exit 3
