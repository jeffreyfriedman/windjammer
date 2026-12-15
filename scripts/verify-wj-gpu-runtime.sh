#!/bin/sh
# Gate for crates/wj-gpu-runtime (package wj_gpu): the DEFAULT-feature crate (real wgpu backend) must build and lint clean,
# on the locked dependency set. The fake-backend tests run with --no-default-features and never compile wgpu_backend.rs,
# so without this gate a compile break in the wgpu path ships green (it did once: InstanceDescriptor::default()).
# Run from the repository root (through the build slot on shared machines).
#   sh scripts/verify-wj-gpu-runtime.sh               build + clippy, default features, --locked
#   sh scripts/verify-wj-gpu-runtime.sh --self-test   plant the known break and require the build to fail, then restore
set -u
cd "$(dirname "$0")/.." || exit 2
F=crates/wj-gpu-runtime/src/wgpu_backend.rs
GOOD='wgpu::InstanceDescriptor::new_without_display_handle_from_env()'
BAD='wgpu::InstanceDescriptor::default()'

gate() {
    cargo build -p wj_gpu --locked || return 1
    cargo clippy -p wj_gpu --all-targets --locked -- -D warnings || return 1
}

if [ "${1:-}" = "--self-test" ]; then
    grep -qF "$GOOD" "$F" || { echo "self-test: $F does not contain the fixed call"; exit 2; }
    # Not vacuous: the unplanted gate must be green first, so a red result below is caused by the plant alone.
    gate >/dev/null 2>&1 || { echo "self-test: the unplanted gate is not green; fix that before trusting the self-test"; exit 2; }
    cp "$F" "$F.mutbak" || exit 2
    trap 'mv "$F.mutbak" "$F"' EXIT
    perl -pi -e 's/\Q'"$GOOD"'\E/'"$BAD"'/' "$F"
    if gate >"${TMPDIR:-/tmp}/wj-gpu-selftest.$$" 2>&1; then rm -f "${TMPDIR:-/tmp}/wj-gpu-selftest.$$"
        echo "self-test FAILED: the gate stayed green with $BAD planted"
        exit 1
    fi
    # ... and red for the planted reason: the build error names the call, not a network or lock failure.
    if ! grep -q 'InstanceDescriptor' "${TMPDIR:-/tmp}/wj-gpu-selftest.$$"; then
        echo "self-test FAILED: the gate went red, but not on the planted InstanceDescriptor call"; cat "${TMPDIR:-/tmp}/wj-gpu-selftest.$$"; rm -f "${TMPDIR:-/tmp}/wj-gpu-selftest.$$"; exit 1
    fi
    rm -f "${TMPDIR:-/tmp}/wj-gpu-selftest.$$"
    echo "self-test ok: the gate goes red with $BAD planted"
    exit 0
fi
gate
