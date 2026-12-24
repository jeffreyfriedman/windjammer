#!/bin/sh
# Mutation checks for the wj_gpu runtime gates. Each mutant plants one bug in one file; the named test must then go
# red BY ITS OWN ASSERTION (not by a compile error), and the file is restored afterwards.
# Before planting, the same test is run unmutated and must be green and must have executed at least one test, so
# a gate that is red for any other reason, or runs nothing, cannot pass this script.
#   sh scripts/verify-wj-gpu-mutations.sh           every fake-level mutant, then a summary (exit 1 if any survives)
#   sh scripts/verify-wj-gpu-mutations.sh --real    every real-path mutant (needs an adapter: lavapipe in CI)
#   sh scripts/verify-wj-gpu-mutations.sh ID...     only the named mutants (CI runs one step per mutant)
#   sh scripts/verify-wj-gpu-mutations.sh --list    the mutant ids (fake-level, then real-path)
# Real-path mutants plant a bug in the device lifecycle of the wgpu backend. They build with the debug-only
# software-adapter-for-tests feature (a machine without a GPU uses lavapipe) and run with WJ_REQUIRE_GPU=1, so a
# missing adapter is a red baseline, never a green skip. `open-admits-software` is killed only where the only adapter
# is a software one (the Linux lavapipe lane); on a machine with a GPU it survives by design.
#   sh scripts/verify-wj-gpu-mutations.sh --self-test   run g2 then g3 back to back; both must be reported "killed" (this
#                                                   catches a misread kill and a stale-binary restore) and every file restored
# Run from anywhere; it works in the repository root that holds it. Through the build slot on shared machines.
set -u
cd "$(dirname "$0")/.." || exit 2
. scripts/lib/test-count.sh
C=crates/wj-gpu-runtime
LOG=$(mktemp "${TMPDIR:-/tmp}/wj-gpu-mut.XXXXXX") || exit 2
bad=0
# restore FILE: put the original back AND give it a fresh mtime. mv alone keeps the backup's old mtime, which can be
# older than the mutant binary cargo already built, so cargo would not rebuild and the next run would test the
# previous mutant. Touching makes the restored file strictly newer than every build product.
restore() { mv "$1.mutbak" "$1" && touch "$1"; }
trap 'rm -f "$LOG"; for f in $C/src/*.rs $C/wj_gpu.wji $C/tests/census/mod.rs; do [ -e "$f.mutbak" ] && restore "$f"; done' EXIT INT TERM

# REAL=1 while a real-path mutant runs (set by real_mutant).
REAL=0
run_tests() {
    if [ "$REAL" = 1 ]; then
        WJ_REQUIRE_GPU=1 cargo test -p wj_gpu --no-default-features --features software-adapter-for-tests --locked "$@" >"$LOG" 2>&1
    else
        cargo test -p wj_gpu --no-default-features --locked "$@" >"$LOG" 2>&1
    fi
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

# real_mutant: as mutant, on the real backend (see the header).
real_mutant() { REAL=1; mutant "$@"; REAL=0; }

real_mutants() {
    # Colab job 43: Drop destroys the device without the lifecycle lock
    real_mutant lifecycle-drop $C/src/wgpu_backend.rs 's/(impl Drop for WgpuBackend \{\n    fn drop\(&mut self\) \{\n)        let _lifecycle = lifecycle_lock\(\);\n/$1/' \
        devices_are_created_and_destroyed_under_the_lifecycle_lock --test real_lifecycle
    # Colab job 43: open enumerates adapters and creates the device without the lifecycle lock
    real_mutant lifecycle-open $C/src/wgpu_backend.rs 's/(fn open_with\([^\n]*\{\n(?:        \/\/[^\n]*\n)*)        let _lifecycle = lifecycle_lock\(\);\n/$1/' \
        devices_are_created_and_destroyed_under_the_lifecycle_lock --test real_lifecycle
    # Colab job 42: every open creates its own instance
    real_mutant instance-per-open $C/src/wgpu_backend.rs 's/INSTANCE\.get_or_init\(new_instance\)\.clone\(\)/new_instance()/' \
        every_open_shares_one_instance --test real_lifecycle
    # Drop never destroys the queue and the device (ManuallyDrop leaks them)
    real_mutant device-leak $C/src/wgpu_backend.rs 's/\n\s*ManuallyDrop::drop\(&mut self\.queue\);\n\s*ManuallyDrop::drop\(&mut self\.device\);//' \
        eight_devices_dropped_at_once_are_all_destroyed --test real_lifecycle
    # G2 on a real stack: Device::open takes the test switch (lane-only: needs a software-only machine)
    real_mutant open-admits-software $C/src/device.rs 's/Device::new\(Box::new\(crate::wgpu_backend::WgpuBackend::open\(\)\?\)\)/Ok(Device::with_backend(Box::new(crate::wgpu_backend::WgpuBackend::open_allowing_software()?)))/' \
        open_refuses_what_only_the_test_switch_admits --test conformance
    # OF0 census: the census prints a hard-coded feature set instead of adapter.features()
    real_mutant census-hardcoded $C/tests/census/mod.rs 's/(fn reported_features\(adapter: &wgpu::Adapter\) -> wgpu::Features \{\n)    adapter\.features\(\)\n/$1    let _ = adapter;\n    wgpu::Features::SHADER_F16 | wgpu::Features::TIMESTAMP_QUERY\n/' \
        printed_features_equal_adapter_features --test gpu_census
}

mutants() {
    # G2: the adapter policy accepts everything
    mutant g2 $C/src/adapter.rs 's/(pub fn check_adapter\(info: &AdapterInfo\) -> Result<\(\), String> \{)/$1\n    if true { return Ok(()); }/' \
        software_drivers_are_refused_by_name --test fake_g2_adapter_policy
    # G3: an unknown spelling picks the first entry instead of an Err
    mutant g3 $C/src/formats.rs 's/Err\(format!\("unknown \{\} `\{\}`; accepted: \{\}", what, s, accepted\.join\(", "\)\)\)/Ok(table[0].1)/' \
        unknown_texture_format_lists_accepted --test fake_g3_validation
    # G4: readback returns the padded bytes
    mutant g4 $C/src/readback.rs 's/(pub fn strip_row_padding\([^{]*\{)/$1\n    if true { return Ok(img.data.clone()); }/' \
        width_65_rgba8_round_trips_tight --test fake_g4_readback_padding
    # G6: the design doc's own mutation, a pub fn exposing a wgpu type from device.rs (compiles under both feature sets)
    mutant g6 $C/src/device.rs 's/\z/\n#[cfg(feature = "wgpu-backend")]\nimpl Device { pub fn raw(&self) -> &wgpu::Device { unimplemented!() } }\n/' \
        no_gpu_library_name_in_the_public_api_or_the_wji --test g6_boundary
    # G6 (backend file): a public accessor in wgpu_backend.rs
    mutant g6-backend $C/src/wgpu_backend.rs 's/\z/\nimpl WgpuBackend { pub fn raw(&self) -> &wgpu::Adapter { &self._adapter } }\n/' \
        no_gpu_library_name_in_the_public_api_or_the_wji --test g6_boundary
    # G6 (surface): a wgpu type on the .wji
    mutant g6-wji $C/wj_gpu.wji 's/(pub fn live_resources\(&self\) -> u64)/$1\n    pub fn raw(&self) -> wgpu::Device/' \
        no_gpu_library_name_in_the_public_api_or_the_wji --test g6_boundary
    # G6 (module): the backend module made public
    mutant g6-pubmod $C/src/lib.rs 's/\nmod wgpu_backend;/\npub mod wgpu_backend;/' \
        the_wgpu_backend_module_is_private --test g6_boundary
    # G11 stand-in: the iota program is off by one
    mutant g11 $C/src/fake.rs 's/&\(i as u32\)\.to_le_bytes\(\)/&((i + 1) as u32).to_le_bytes()/' \
        fake_iota_matches_the_cpu_reference --test fake_g11_stand_in
    # Lifetime: releasing does not bump the generation
    mutant lifetime $C/src/device.rs 's/slot\.generation = next;/let _ = next;/' \
        a_reused_slot_does_not_resurrect_the_old_handle --test lifetime
    # No panics: the device range check is gone (the fake alone would catch it; the permissive backend does not)
    mutant range $C/src/device.rs 's/if end > size \{/if false {/' \
        device_range_checks_do_not_depend_on_the_backend --test fake_g3_validation
    # No panics: offset + len wraps instead of failing
    mutant overflow $C/src/device.rs 's/\.checked_add\(len\)\s*\.ok_or_else\(\|\| format!\("\{\} of \{\} bytes at offset \{\} overflows u64", verb, len, offset\)\)\?;/.wrapping_add(len);/' \
        buffer_offset_plus_len_overflow_is_an_error --test fake_g3_validation
    # No panics: the row arithmetic multiplies without checking
    mutant rowmul $C/src/backend.rs 's/let tight = width\s*\.checked_mul\(bytes_per_texel\)\s*\.ok_or_else\(\|\| format!\("a row of \{\} texels of \{\} bytes overflows u32", width, bytes_per_texel\)\)\?;/let tight = width.wrapping_mul(bytes_per_texel);/' \
        row_arithmetic_overflow_is_an_error_not_a_panic --test fake_g4_readback_padding
    # No panics: the fake's dispatch thread count stops checking the third multiply
    mutant threads $C/src/fake.rs 's/\.and_then\(\|v\| v\.checked_mul\(d\[2\] as u64\)\)/.map(|v| v.wrapping_mul(d[2] as u64))/' \
        dispatch_thread_count_overflow_is_an_error --test fake_g3_validation
    # Handles: a slot at the last generation wraps instead of retiring
    mutant generation $C/src/device.rs 's/if let Some\(next\) = slot\.generation\.checked_add\(1\) \{/if let Some(next) = Some(slot.generation.wrapping_add(1)) {/' \
        a_slot_at_the_last_generation_is_retired_not_wrapped --lib
    # Fake: an unregistered (user) shader is accepted and mapped onto a registered built-in
    mutant swap $C/src/fake.rs 's/(\.find\(\|\(src, _\)\| src == wgsl\))/$1.or(self.registry.first())/' \
        a_user_shader_is_never_replaced_by_a_built_in --test fake_g3_validation
    # Fake: entry points match by substring
    mutant substring $C/src/fake.rs 's/\.find\(\|\(name, _\)\| name == entry\)/.find(|(name, _)| name.contains(entry))/' \
        entry_points_match_exactly_never_by_substring --test fake_g3_validation
}

if [ "${1:-}" = "--self-test" ]; then
    before=$(cat $C/src/*.rs $C/wj_gpu.wji | cksum)
    out=$(sh "$0" g2 g3 2>&1); rc=$?
    after=$(cat $C/src/*.rs $C/wj_gpu.wji | cksum)
    echo "$out"
    for id in g2 g3; do
        echo "$out" | grep -q "^killed  *$id:" || { echo "self-test FAILED: $id was not reported killed"; exit 1; }
    done
    [ "$rc" -eq 0 ] || { echo "self-test FAILED: exit $rc"; exit 1; }
    [ "$before" = "$after" ] || { echo "self-test FAILED: a mutated file was not restored"; exit 1; }
    echo "self-test ok: g2 and g3 killed back to back, files restored"
    exit 0
fi
IDS="g2 g3 g4 g6 g6-backend g6-wji g6-pubmod g11 lifetime range overflow rowmul threads generation swap substring"
REAL_IDS="lifecycle-drop lifecycle-open instance-per-open device-leak open-admits-software census-hardcoded"
if [ "${1:-}" = "--list" ]; then echo "$IDS"; echo "$REAL_IDS"; exit 0; fi
if [ "${1:-}" = "--real" ]; then
    WANT="$REAL_IDS"
    real_mutants
else
    WANT="$*"
    for w in $WANT; do case " $IDS $REAL_IDS " in *" $w "*) ;; *) echo "unknown mutant id: $w (ids: $IDS $REAL_IDS)" >&2; exit 2 ;; esac; done
    mutants
    # Real-path mutants run only when named (they need an adapter); with no ids, WANT is empty and they are skipped.
    if [ -n "$WANT" ]; then real_mutants; fi
fi
if [ "$bad" -ne 0 ]; then echo "wj_gpu mutations: $bad problem(s)"; exit 1; fi
echo "wj_gpu mutations: every mutant killed"
