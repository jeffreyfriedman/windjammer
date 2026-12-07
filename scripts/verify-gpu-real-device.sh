#!/usr/bin/env bash
# The GPU worker on a real device (design interp-gpu-worker.md phase P3). Run it on a machine with a hardware GPU:
# Linux, WSL2 (Vulkan), native Windows in Git Bash (DX12/Vulkan) or macOS outside a sandbox (Metal). It
#   1. lists every adapter (backend, name, driver, native f64) and the one picked, then the contract probe per width;
#   2. runs the worker's real-device tests, the route through the real device (`--features gpu-real`), the
#      gpu_offload_a0 and gpu_launch tests;
#   3. runs scripts/verify-gpu-launch-mutations.sh;
#   4. prints a pass/fail summary with counts and every SKIPPED line.
# Each job runs under a hard timeout (WJ_GPU_JOB_TIMEOUT seconds, default 900; builds WJ_GPU_BUILD_TIMEOUT, default
# 3600), so a driver reset (TDR) or a hung launch ends that job, not the run. Exit 0 only when every job passed and a
# device was picked; 2 when no hardware adapter was found (nothing was proved on a device); 1 otherwise.
# `--no-mutations` skips step 3 (a quick run; the result then says so).
# `--allow-software-adapter` (CI only) builds the test-only feature `software-adapter-for-tests` and lets a software
# adapter (lavapipe) stand in when no hardware one exists: the probes and the spot-checks run unchanged, and the result
# says plainly "SOFTWARE ADAPTER (lavapipe): correctness only, not a hardware result". Without the flag a software
# adapter is refused and the exit code is 2. 
# `--allow-noncompliant-adapter` (CI/WSL only) builds the test-only feature `noncompliant-adapter-for-tests`, so a
# non-conformant driver that reaches hardware (Mesa dzn: Vulkan on D3D12) is listed; the run is labelled
# "NONCOMPLIANT DRIVER (e.g. dzn): validation only". It is independent of the software flag (dzn is hardware).
# `--self-test` checks the timeout machinery on a hung child and exits. Location-agnostic: works from any checkout
# path, any current directory.
set -u
mutations=yes
software=no
noncompliant=no
selftest=no
for a in "$@"; do
    case $a in
        --no-mutations) mutations=no ;;
        --allow-software-adapter) software=yes ;;
        --allow-noncompliant-adapter) noncompliant=yes ;;
        --self-test) selftest=yes ;;
        *) echo "usage: verify-gpu-real-device.sh [--no-mutations] [--allow-software-adapter] [--allow-noncompliant-adapter] [--self-test]" >&2; exit 64 ;;
    esac
done
here=$(cd "$(dirname "$0")/.." && pwd) || exit 1
cd "$here" || exit 1
JOB_T=${WJ_GPU_JOB_TIMEOUT:-900}
BUILD_T=${WJ_GPU_BUILD_TIMEOUT:-3600}
# logs: $WJ_GPU_LOGS if set (created), else a fresh temp directory
if [ $selftest = yes ]; then logs=${TMPDIR:-/tmp}
elif [ -n "${WJ_GPU_LOGS:-}" ]; then logs=$WJ_GPU_LOGS; mkdir -p "$logs" || exit 1; else logs=$(mktemp -d 2>/dev/null || mktemp -d -t wjgpu) || exit 1; fi
echo "verify-gpu-real-device: repo $here; logs $logs; job timeout ${JOB_T}s, build timeout ${BUILD_T}s"
echo "os: $(uname -s 2>/dev/null) $(uname -r 2>/dev/null); commit $(git rev-parse --short HEAD 2>/dev/null || echo unknown)"

results=()
software_used=no
passed=0; failed=0; skipped=0; jobs_failed=0

# bounded SECS LOG CMD...: run CMD with output to LOG, killed after SECS. Returns CMD's status, 124 on timeout.
bounded() {
    secs=$1; log=$2; shift 2
    if [ -z "${WJ_GPU_NO_TIMEOUT_CMD:-}" ] && command -v timeout >/dev/null 2>&1; then
        timeout -k 30 "$secs" "$@" >"$log" 2>&1
        return $?
    fi
    # No `timeout`: run the job in its own process group (job control gives a background job its own group, whose id
    # is the job's pid) and kill the whole group, so cargo's children (rustc, the test binary, a hung driver call) die
    # with it, not only cargo.
    set -m
    "$@" >"$log" 2>&1 &
    pid=$!
    set +m
    ( sleep "$secs"; kill -TERM -- "-$pid" 2>/dev/null; sleep "${WJ_GPU_KILL_GRACE:-30}"; kill -KILL -- "-$pid" 2>/dev/null ) &
    dog=$!
    wait "$pid"; rc=$?
    kill "$dog" 2>/dev/null; wait "$dog" 2>/dev/null
    kill -KILL -- "-$pid" 2>/dev/null
    if [ $rc -eq 143 ] || [ $rc -eq 137 ]; then return 124; fi
    return $rc
}

if [ $selftest = yes ]; then
    # a hung child with a grandchild, under the no-`timeout` fallback: the whole group must die, the status be 124
    WJ_GPU_NO_TIMEOUT_CMD=1 WJ_GPU_KILL_GRACE=1
    export WJ_GPU_NO_TIMEOUT_CMD WJ_GPU_KILL_GRACE
    tlog="${TMPDIR:-/tmp}/wj-selftest-$$.log"; pf="$tlog.pid"
    # the job's grandchild records its pid, then sleeps (kill -0 says whether it survived the timeout)
    bounded 2 "$tlog" sh -c "sleep 300 & echo \$! > '$pf'; wait"; rc=$?
    sleep 1
    gc=$(cat "$pf" 2>/dev/null)
    alive=no
    if [ -n "$gc" ] && kill -0 "$gc" 2>/dev/null; then alive=yes; kill -KILL "$gc" 2>/dev/null; fi
    rm -f "$tlog" "$pf"
    if [ $rc -eq 124 ] && [ -n "$gc" ] && [ $alive = no ]; then echo "self-test: PASS (hung job's whole group killed, status 124)"; exit 0; fi
    echo "self-test: FAIL (status $rc, grandchild '$gc' alive: $alive)"; exit 1
fi

# job NAME SECS CMD...: run, count test results and SKIPPED lines, record the outcome.
job() {
    name=$1; secs=$2; shift 2
    log="$logs/$(echo "$name" | tr -c 'A-Za-z0-9_-' '_').log"
    echo "--- $name: $*"
    bounded "$secs" "$log" "$@"; rc=$?
    p=0; f=0
    while read -r a b; do p=$((p + a)); f=$((f + b)); done < <(sed -n 's/^test result: [a-zA-Z]*\. \([0-9]*\) passed; \([0-9]*\) failed.*/\1 \2/p' "$log")
    s=$(grep -c '^SKIPPED:\|\.\.\. SKIPPED:' "$log")
    grep 'SKIPPED:' "$log" | sed 's/^.*SKIPPED:/    SKIPPED:/'
    passed=$((passed + p)); failed=$((failed + f)); skipped=$((skipped + s))
    if [ $rc -eq 124 ]; then
        verdict="TIMEOUT after ${secs}s"
    elif [ $rc -eq 0 ]; then
        verdict=PASS
    else
        verdict="FAIL (exit $rc)"
    fi
    [ "$verdict" = PASS ] || { jobs_failed=$((jobs_failed + 1)); tail -n 30 "$log" | sed 's/^/    | /'; }
    line=$(printf '%-34s %-20s %5s passed %3s failed %3s skipped  %s' "$name" "$verdict" "$p" "$f" "$s" "$log")
    echo "$line"
    results+=("$line")
}

export CARGO_TERM_COLOR=never
feat_worker=wgpu
feat_root=gpu-real
if [ $software = yes ]; then
    feat_worker=software-adapter-for-tests
    feat_root=gpu-software-for-tests
    # read by the test harness only, never by the worker
    export WJ_GPU_ALLOW_SOFTWARE_ADAPTER=1
    echo "SOFTWARE ADAPTER (lavapipe): correctness only, not a hardware result (--allow-software-adapter)"
fi
if [ $noncompliant = yes ]; then
    feat_worker="$feat_worker,noncompliant-adapter-for-tests"
    if [ $software = yes ]; then feat_root="$feat_root,gpu-noncompliant-for-tests"; else feat_root=gpu-noncompliant-for-tests; fi
    echo "NONCOMPLIANT DRIVER (e.g. dzn): validation only (--allow-noncompliant-adapter)"
fi
# Builds first, under the build timeout, so the test timeouts measure the device, not the compiler.
job "build worker (wgpu)" "$BUILD_T" cargo build -p wj-gpu-worker --features "$feat_worker" --bins --tests
job "build wj tests (gpu-real)" "$BUILD_T" cargo test --features "$feat_root" --no-run --test all
job "build wj lib tests" "$BUILD_T" cargo test --no-run --lib

echo "--- adapters"
alog="$logs/adapters.log"
aflags=""
[ $software = yes ] && aflags="--allow-software-adapter"
# the built binary run directly: `cargo run` sets DYLD_* for its child, and the worker refuses any DYLD_* variable
tdir=$(cargo metadata --format-version 1 --no-deps 2>/dev/null | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
wexe="$tdir/debug/wj-gpu-worker"; [ -x "$wexe" ] || wexe="$wexe.exe"
bounded "$JOB_T" "$alog" "$wexe" adapters $aflags; arc=$?
cat "$alog"
case $arc in
    0) device=yes; results+=("$(printf '%-34s %-20s' adapters 'PASS (device picked)')")
       if grep -q '^SOFTWARE ADAPTER' "$alog"; then software_used=yes; fi ;;
    3) device=no; results+=("$(printf '%-34s %-20s' adapters 'NO DEVICE')") ;;
    *) device=no; jobs_failed=$((jobs_failed + 1)); results+=("$(printf '%-34s %-20s' adapters "FAIL (exit $arc)")") ;;
esac

job "worker real-device tests" "$JOB_T" cargo test -p wj-gpu-worker --features "$feat_worker" --test real_device -- --nocapture --test-threads=1
job "worker lib + e2e (wgpu)" "$JOB_T" cargo test -p wj-gpu-worker --features "$feat_worker" --lib --test worker
job "route through the device" "$JOB_T" cargo test --features "$feat_root" --test all -- gpu_worker_route --nocapture --test-threads=1
job "gpu_offload_a0" "$JOB_T" cargo test --features "$feat_root" --test all -- gpu_offload_a0
job "gpu_launch (lib)" "$JOB_T" cargo test --lib gpu_launch
if [ $mutations = yes ]; then
    job "launch mutations" "$BUILD_T" sh scripts/verify-gpu-launch-mutations.sh
else
    results+=("$(printf '%-34s %-20s' 'launch mutations' 'NOT RUN (--no-mutations)')")
fi

echo
echo "=== summary ==="
for l in "${results[@]}"; do echo "$l"; done
echo "tests: $passed passed, $failed failed, $skipped SKIPPED lines; jobs failed: $jobs_failed"
if [ "$device" != yes ]; then
    echo "RESULT: NO DEVICE - nothing was proved on a GPU (the build and the CPU paths only)"
    exit 2
fi
if [ $jobs_failed -eq 0 ] && [ $failed -eq 0 ]; then
    if [ $software_used = yes ]; then
        echo "RESULT: PASS on a SOFTWARE ADAPTER (lavapipe): correctness only, not a hardware result"
    elif [ $noncompliant = yes ]; then
        echo "RESULT: PASS on a NONCOMPLIANT DRIVER (e.g. dzn): validation only"
    else
        echo "RESULT: PASS on a real device"
    fi
    exit 0
fi
echo "RESULT: FAIL"
exit 1
