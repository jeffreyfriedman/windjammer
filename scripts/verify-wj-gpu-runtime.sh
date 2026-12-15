#!/bin/sh
# Gate for crates/wj-gpu-runtime (package wj_gpu): the DEFAULT-feature crate (real wgpu backend) must build and lint clean,
# on the locked dependency set. The fake-backend tests run with --no-default-features and never compile wgpu_backend.rs,
# so without this gate a compile break in the wgpu path ships green (it did once: InstanceDescriptor::default()).
# Run from the repository root (through the build slot on shared machines).
#   sh scripts/verify-wj-gpu-runtime.sh               build + clippy, default features, --locked
#   sh scripts/verify-wj-gpu-runtime.sh --self-test   plant the known break and require the build to fail, then restore
set -u
F=crates/wj-gpu-runtime/src/wgpu_backend.rs
GOOD='wgpu::InstanceDescriptor::new_without_display_handle_from_env()'
BAD='wgpu::InstanceDescriptor::default()'

gate() {
    cargo build -p wj_gpu --locked || return 1
    cargo clippy -p wj_gpu --all-targets --locked -- -D warnings || return 1
}

if [ "${1:-}" = "--self-test" ]; then
    grep -qF "$GOOD" "$F" || { echo "self-test: $F does not contain the fixed call"; exit 2; }
    cp "$F" "$F.mutbak" || exit 2
    trap 'mv "$F.mutbak" "$F"' EXIT
    perl -pi -e 's/\Q'"$GOOD"'\E/'"$BAD"'/' "$F"
    if gate >/dev/null 2>&1; then
        echo "self-test FAILED: the gate stayed green with $BAD planted"
        exit 1
    fi
    echo "self-test ok: the gate goes red with $BAD planted"
    exit 0
fi
gate
