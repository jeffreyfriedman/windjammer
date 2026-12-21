#!/usr/bin/env bash
# The GPU worker on a real device (design interp-gpu-worker.md phase P3). Run it on a machine with a GPU (hardware, else software):
# Linux, WSL2 (Vulkan), native Windows in Git Bash (DX12/Vulkan) or macOS outside a sandbox (Metal). It
#   1. lists every adapter (backend, name, driver, native f64) and the one picked, then the contract probe per width;
#   2. runs the worker's real-device tests, the route through the real device (`--features gpu-real`), the
#      gpu_offload_a0 and gpu_launch tests;
#   3. runs scripts/verify-gpu-launch-mutations.sh;
#   4. prints a pass/fail summary with counts and every SKIPPED line.
# Each job runs under a hard timeout (WJ_GPU_JOB_TIMEOUT seconds, default 900; builds WJ_GPU_BUILD_TIMEOUT, default
# 3600), so a driver reset (TDR) or a hung launch ends that job, not the run. Exit 0 only when every job passed and a
# device was picked; 2 when no device at all was found (nothing was proved on a device); 1 otherwise.
# The mutation job has its own timeout, WJ_GPU_MUTATION_TIMEOUT (default: mutants x WJ_GPU_MUTANT_SECS, 600, + 600).
# `--no-mutations` skips step 3 (a quick run; the result then says so).
# `--require-gpu` makes any "SKIPPED: ... no GPU adapter" line a failure and a run with no adapter at all exit 2: any
# adapter will do, software included (hosted CI on Linux and Windows uses it, on lavapipe and WARP). It leaves
# WJ_GPU_REQUIRE_DEVICE unset.
# `--require-hardware` implies `--require-gpu` and also sets WJ_GPU_REQUIRE_DEVICE=1, so the tests themselves fail
# unless they get a HARDWARE adapter (a software adapter is not a device proof): the flag for a machine with a GPU
# (the owner's PC, a GPU runner). The route proof (`gpu_worker_route`) and the launch mutants run with `gpu-real` either
# way. WJ_GPU_FEATURES (set here) carries those root features to scripts/verify-gpu-launch-mutations.sh.
# The test builds always carry the test-only feature `software-adapter-for-tests` (no flag): a hardware adapter is
# used when there is one, else a software one (lavapipe on Linux, WARP on Windows; macOS has no software Metal, so a
# Mac without a GPU device prints `SKIPPED: no GPU adapter` and exits 2). The run says which adapter ran, e.g.
# `ADAPTER: llvmpipe (LLVM 17) (vulkan, software) type=cpu`, and a software run is labeled "correctness only, not a
# hardware result". Before the test builds, a build WITHOUT the test feature (the release configuration) is checked to
# refuse software adapters and to refuse the retired `--allow-software-adapter` argument. Production routing is unchanged:
# hardware, otherwise the CPU, never software.
# `--allow-noncompliant-adapter` (CI/WSL only) builds the test-only feature `noncompliant-adapter-for-tests`, so a
# non-conformant driver that reaches hardware (Mesa dzn: Vulkan on D3D12) is listed; the run is labeled
# "NONCOMPLIANT DRIVER (e.g. dzn): validation only". (dzn is hardware.)
# `--self-test` checks the timeout machinery on a hung child and exits. Location-agnostic: works from any checkout
# path, any current directory.
set -u
mutations=yes
require=no
hardware=no
noncompliant=no
selftest=no
for a in "$@"; do
    case $a in
        --no-mutations) mutations=no ;;
        --require-gpu) require=yes ;;
        --require-hardware) require=yes; hardware=yes ;;
        --allow-noncompliant-adapter) noncompliant=yes ;;
        --self-test) selftest=yes ;;
        *) echo "usage: verify-gpu-real-device.sh [--no-mutations] [--require-gpu | --require-hardware] [--allow-noncompliant-adapter] [--self-test]" >&2; exit 64 ;;
    esac
done
here=$(cd "$(dirname "$0")/.." && pwd) || exit 1
cd "$here" || exit 1
. "$here/scripts/lib/kill-tree.sh"
JOB_T=${WJ_GPU_JOB_TIMEOUT:-900}
BUILD_T=${WJ_GPU_BUILD_TIMEOUT:-3600}
# The mutation job rebuilds and runs the route tests once per mutant: its bound scales with the mutant count (the
# per-mutant seconds are printed by the script; measure, then set WJ_GPU_MUTANT_SECS). Default 600 s per mutant.
n_mutants=$(grep -c '^mutate ' scripts/verify-gpu-launch-mutations.sh 2>/dev/null || echo 9)
MUT_T=${WJ_GPU_MUTATION_TIMEOUT:-$(( n_mutants * ${WJ_GPU_MUTANT_SECS:-600} + 600 ))}
# logs: $WJ_GPU_LOGS if set (created), else a fresh temp directory
if [ $selftest = yes ]; then logs=${TMPDIR:-/tmp}
elif [ -n "${WJ_GPU_LOGS:-}" ]; then logs=$WJ_GPU_LOGS; mkdir -p "$logs" || exit 1; else logs=$(mktemp -d 2>/dev/null || mktemp -d -t wjgpu) || exit 1; fi
echo "verify-gpu-real-device: repo $here; logs $logs; job timeout ${JOB_T}s, build timeout ${BUILD_T}s, mutation timeout ${MUT_T}s"
echo "os: $(uname -s 2>/dev/null) $(uname -r 2>/dev/null); commit $(git rev-parse --short HEAD 2>/dev/null || echo unknown)"

results=()
software_used=no
passed=0; failed=0; skipped=0; jobs_failed=0; noadapter_skips=0; adapter_summary=""

# apply_require: WJ_GPU_REQUIRE_DEVICE=1 (the tests demand a hardware adapter) only under --require-hardware; --require-gpu
# (any adapter, no SKIPPED) and no flag leave it unset, so hosted CI on lavapipe or WARP stays green.
apply_require() {
    if [ $hardware = yes ]; then WJ_GPU_REQUIRE_DEVICE=1; export WJ_GPU_REQUIRE_DEVICE; else unset WJ_GPU_REQUIRE_DEVICE; fi
}

# bounded SECS LOG CMD...: run CMD with output to LOG, killed after SECS. Returns CMD's status, 124 on timeout.
# On Windows (Git Bash) never `timeout`: it signals the MSYS process only, and cargo's native children would live on,
# so the fallback below (which kills the native tree with taskkill /T) is used there.
bounded() {
    secs=$1; log=$2; shift 2
    if [ -z "${WJ_GPU_NO_TIMEOUT_CMD:-}" ] && ! on_windows && command -v timeout >/dev/null 2>&1; then
        timeout -k "${WJ_GPU_KILL_GRACE:-30}" "$secs" "$@" >"$log" 2>&1
        rc=$?
        # 137: the job ignored TERM and `timeout -k` had to KILL it, still a timeout
        if [ $rc -eq 137 ]; then return 124; fi
        return $rc
    fi
    # No `timeout`: run the job in its own process group (job control gives a background job its own group, whose id
    # is the job's pid) and kill the whole group, so cargo's children (rustc, the test binary, a hung driver call) die
    # with it, not only cargo. The watchdog has its own group too, so stopping it also stops its `sleep` (no orphan).
    # The timeout decision comes from a flag, not from the exit status: the watchdog creates a flag file in this job's
    # own private scratch dir before it kills anything, and whenever that flag exists the job timed out (124). What
    # status a killed job reports is up to the OS (143/137 on POSIX, 0 for a job killed by `taskkill /T` on Windows,
    # 0 for a job that traps TERM and exits cleanly), so no status is trusted and nothing here branches on the OS.
    bounded_flagdir=$(mktemp -d "${TMPDIR:-/tmp}/wjbounded.XXXXXX") || return 1
    set -m
    "$@" >"$log" 2>&1 &
    pid=$!
    ( sleep "$secs"; : >"$bounded_flagdir/fired"; kill_tree "$pid" TERM; sleep "${WJ_GPU_KILL_GRACE:-30}"; kill_tree "$pid" KILL ) &
    dog=$!
    set +m
    bounded_dog=$dog
    wait "$pid"; rc=$?
    kill -TERM -- "-$dog" 2>/dev/null; wait "$dog" 2>/dev/null
    kill_tree "$pid" KILL
    # The flag wins over the status: if the watchdog's sleep ends just as the job exits on its own, a finished job
    # reads as 124. That race only ever turns a job at the very limit into a timeout, which is harmless for a timeout gate.
    fired=no
    [ -e "$bounded_flagdir/fired" ] && fired=yes
    rm -rf "$bounded_flagdir"
    if [ $fired = yes ]; then return 124; fi
    return $rc
}

if [ $selftest = yes ]; then
    # a hung child with a grandchild, under the no-`timeout` fallback: the whole group must die, the status be 124
    WJ_GPU_NO_TIMEOUT_CMD=1 WJ_GPU_KILL_GRACE=1
    export WJ_GPU_NO_TIMEOUT_CMD WJ_GPU_KILL_GRACE
    tlog="${TMPDIR:-/tmp}/wj-selftest-$$.log"; pf="$tlog.pid"
    # the job's grandchild records its pid, then sleeps (kill -0 says whether it survived the timeout)
    bounded 2 "$tlog" sh -c "sleep 300 & echo \$! > '$pf'; wait"; hung_rc=$?
    sleep 1
    gc=$(cat "$pf" 2>/dev/null)
    alive=no
    if [ -n "$gc" ] && kill -0 "$gc" 2>/dev/null; then alive=yes; kill -KILL "$gc" 2>/dev/null; fi
    rm -f "$tlog" "$pf"
    # a job that traps TERM and exits 0 (what a Windows job killed by taskkill reads as): the watchdog fired, so 124
    bounded 1 "$tlog" sh -c 'trap "exit 0" TERM; while :; do sleep 1; done'; trap_rc=$?
    rm -f "$tlog"
    # a job that ends on its own (after the watchdog has started its `sleep`): the watchdog and that `sleep` must be
    # gone with it (its group is empty)
    bounded 300 "$tlog" sleep 1
    # (the group's last member, the TERMed `sleep`, may take a moment to exit: up to 2 s)
    dog_left=yes
    for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
        kill -0 -- "-$bounded_dog" 2>/dev/null || { dog_left=no; break; }
        sleep 0.1
    done
    [ $dog_left = yes ] && kill -KILL -- "-$bounded_dog" 2>/dev/null
    rm -f "$tlog"
    # Windows: a NATIVE grandchild (ping.exe) is in no POSIX group; it must die too (taskkill /T)
    native=n/a
    if on_windows; then
        wf="$tlog.winpid"
        bounded 2 "$tlog" sh -c "ping -n 300 127.0.0.1 >/dev/null & cat /proc/\$!/winpid > '$wf'; wait"; nrc=$?
        sleep 1
        wgc=$(cat "$wf" 2>/dev/null)
        native=dead
        if [ -z "$wgc" ]; then native="no pid recorded"
        elif tasklist //FI "PID eq $wgc" //NH 2>/dev/null | grep -qi ping; then native=alive; taskkill //F //PID "$wgc" >/dev/null 2>&1
        elif [ $nrc -ne 124 ]; then native="status $nrc"; fi
        rm -f "$tlog" "$wf"
    fi
    # with `timeout` (where it is used): a job that ignores TERM is KILLed after the grace, and that is still 124
    trc=n/a
    if ! on_windows && command -v timeout >/dev/null 2>&1; then
        WJ_GPU_NO_TIMEOUT_CMD= bounded 1 "$tlog" sh -c 'trap "" TERM; while :; do sleep 1; done'; trc=$?
        rm -f "$tlog"
    fi
    # the flags: --require-gpu must not demand hardware, --require-hardware must
    flags_ok=yes
    for mode in none gpu hardware; do
        require=no; hardware=no
        case $mode in gpu) require=yes ;; hardware) require=yes; hardware=yes ;; esac
        WJ_GPU_REQUIRE_DEVICE=stale; export WJ_GPU_REQUIRE_DEVICE
        apply_require
        got=${WJ_GPU_REQUIRE_DEVICE:-unset}
        want=unset; [ $mode = hardware ] && want=1
        if [ "$got" != "$want" ]; then echo "self-test: FAIL (--require mode '$mode': WJ_GPU_REQUIRE_DEVICE=$got, want $want)"; flags_ok=no; fi
    done
    unset WJ_GPU_REQUIRE_DEVICE
    # the parser itself: --require-gpu and --require-hardware are accepted, a typo is not
    bash "$0" --require-gpu-typo >/dev/null 2>&1; [ $? -eq 64 ] || { echo "self-test: FAIL (an unknown flag was accepted)"; flags_ok=no; }
    if [ $hung_rc -eq 124 ] && [ $trap_rc -eq 124 ] && [ -n "$gc" ] && [ $alive = no ] && [ $dog_left = no ] && [ "$native" != alive ] && [ "$native" != "no pid recorded" ] && [ "${native#status}" = "$native" ] && { [ "$trc" = n/a ] || [ "$trc" = 124 ]; } && [ $flags_ok = yes ]; then
        echo "self-test: PASS (hung job's whole group killed, status 124; a TERM-trapping job that exits 0 still 124; watchdog reaped; native grandchild: $native; timeout -k status: $trc; --require-gpu does not set WJ_GPU_REQUIRE_DEVICE, --require-hardware does)"; exit 0
    fi
    echo "self-test: FAIL (status $hung_rc, TERM-trapping exit-0 job status $trap_rc (want 124), grandchild '$gc' alive: $alive, watchdog left: $dog_left, native grandchild: $native, timeout -k status: $trc (want 124), flags ok: $flags_ok)"; exit 1
fi

# job NAME SECS CMD...: run, count test results and SKIPPED lines, record the outcome.
job() {
    name=$1; secs=$2; shift 2
    log="$logs/$(echo "$name" | tr -c 'A-Za-z0-9_-' '_').log"
    echo "--- $name: $*"
    bounded "$secs" "$log" "$@"; rc=$?
    p=0; f=0
    while read -r a b; do p=$((p + a)); f=$((f + b)); done < <(sed -n -E 's/^test result: [a-zA-Z]*\. ([0-9]*) passed; ([0-9]*) failed.*/\1 \2/p' "$log")
    s=$(grep -c -E '^SKIPPED:|\.\.\. SKIPPED:' "$log")
    grep 'SKIPPED:' "$log" | sed 's/^.*SKIPPED:/    SKIPPED:/'
    # which adapter ran (name, backend, hardware or software, device type), once per distinct line
    grep 'ADAPTER:' "$log" | sed 's/^.*ADAPTER:/    ADAPTER:/' | sort -u
    ns=$(grep -c 'SKIPPED:.*no GPU adapter' "$log")
    noadapter_skips=$((noadapter_skips + ns))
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
# The test builds always carry the test-only software switch (no flag); a build without it is checked first.
feat_worker=software-adapter-for-tests
feat_root=gpu-software-for-tests
if [ $noncompliant = yes ]; then
    feat_worker="$feat_worker,noncompliant-adapter-for-tests"
    feat_root="$feat_root,gpu-noncompliant-for-tests"
    echo "NONCOMPLIANT DRIVER (e.g. dzn): validation only (--allow-noncompliant-adapter)"
fi
# What the launch mutation script and the tests read: the root crate's features (gpu-real is in both sets), and whether a
# missing hardware adapter is a failure (`--require-gpu`: the tests then fail instead of printing SKIPPED).
WJ_GPU_FEATURES=$feat_root
export WJ_GPU_FEATURES
apply_require
# The release configuration (no test feature) refuses software adapters: build it, check it, keep nothing of it.
job "build worker (release cfg)" "$BUILD_T" cargo build -p wj-gpu-worker --features wgpu --bin wj-gpu-worker
tdir=$(cargo metadata --format-version 1 --no-deps 2>/dev/null | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
wexe="$tdir/debug/wj-gpu-worker"; [ -x "$wexe" ] || wexe="$wexe.exe"
rexe="$logs/wj-gpu-worker-release-cfg"; [ -x "$wexe" ] && cp "$wexe" "$rexe"
refuse_ok=yes; refuse_why=""
if [ ! -x "$rexe" ]; then refuse_ok=no; refuse_why="no release-cfg binary"; else
    if "$rexe" --version 2>/dev/null | grep -q 'TEST BUILD'; then refuse_ok=no; refuse_why="the release cfg says TEST BUILD"; fi
    "$rexe" adapters --allow-software-adapter >/dev/null 2>&1; [ $? -eq 2 ] || { refuse_ok=no; refuse_why="$refuse_why; the retired flag is not a usage error"; }
    "$rexe" adapters >"$logs/adapters-release-cfg.log" 2>&1; rrc=$?
    if grep -q -E '^SOFTWARE ADAPTER|^ADAPTER:.*software' "$logs/adapters-release-cfg.log"; then refuse_ok=no; refuse_why="$refuse_why; the release cfg picked a software adapter"; fi
    if [ $rrc -ne 0 ] && [ $rrc -ne 3 ]; then refuse_ok=no; refuse_why="$refuse_why; adapters exit $rrc"; fi
fi
if [ $refuse_ok = yes ]; then
    echo "non-test build refuses software adapters: ok"
    results+=("$(printf '%-34s %-20s' 'non-test build refuses software' PASS)")
else
    echo "non-test build refuses software adapters: FAIL ($refuse_why)"
    jobs_failed=$((jobs_failed + 1)); results+=("$(printf '%-34s %-20s' 'non-test build refuses software' "FAIL ($refuse_why)")")
fi
# Builds first, under the build timeout, so the test timeouts measure the device, not the compiler.
job "build worker (wgpu)" "$BUILD_T" cargo build -p wj-gpu-worker --features "$feat_worker" --bins --tests
job "build wj tests (gpu-real)" "$BUILD_T" cargo test --features "$feat_root" --no-run --test all
job "build wj lib tests" "$BUILD_T" cargo test --no-run --lib

echo "--- adapters"
alog="$logs/adapters.log"
# the built binary run directly: `cargo run` sets DYLD_* for its child, and the worker refuses any DYLD_* variable
wexe="$tdir/debug/wj-gpu-worker"; [ -x "$wexe" ] || wexe="$wexe.exe"
bounded "$JOB_T" "$alog" "$wexe" adapters; arc=$?
cat "$alog"
case $arc in
    0) device=yes; results+=("$(printf '%-34s %-20s' adapters 'PASS (device picked)')")
       if grep -q '^SOFTWARE ADAPTER' "$alog"; then software_used=yes; fi
       adapter_summary=$(grep -m1 '^ADAPTER:' "$alog") ;;
    3) device=no; results+=("$(printf '%-34s %-20s' adapters 'NO DEVICE')") ;;
    *) device=no; jobs_failed=$((jobs_failed + 1)); results+=("$(printf '%-34s %-20s' adapters "FAIL (exit $arc)")") ;;
esac

job "worker real-device tests" "$JOB_T" cargo test -p wj-gpu-worker --features "$feat_worker" --test real_device -- --nocapture --test-threads=1
job "worker lib + e2e (wgpu)" "$JOB_T" cargo test -p wj-gpu-worker --features "$feat_worker" --lib --test worker
job "route through the device" "$JOB_T" cargo test --features "$feat_root" --test all -- gpu_worker_route --nocapture --test-threads=1
job "gpu_offload_a0" "$JOB_T" cargo test --features "$feat_root" --test all -- gpu_offload_a0
job "gpu_launch (lib)" "$JOB_T" cargo test --lib gpu_launch
if [ $mutations = yes ]; then
    job "launch mutations" "$MUT_T" sh scripts/verify-gpu-launch-mutations.sh
    # per-mutant outcome and seconds, so the timeout bound comes from measurement
    sed -n -E 's/^(killed|SURVIVED|NOT APPLIED|survivors)/    mutant: \1/p' "$logs/$(echo "launch mutations" | tr -c 'A-Za-z0-9_-' '_').log"
else
    results+=("$(printf '%-34s %-20s' 'launch mutations' 'NOT RUN (--no-mutations)')")
fi

echo
echo "=== summary ==="
for l in "${results[@]}"; do echo "$l"; done
echo "tests: $passed passed, $failed failed, $skipped SKIPPED lines; jobs failed: $jobs_failed"
if [ -n "$adapter_summary" ]; then echo "$adapter_summary"; else echo "ADAPTER: none"; fi
if [ "$device" != yes ]; then
    if [ $jobs_failed -ne 0 ] || [ $failed -ne 0 ]; then echo "RESULT: FAIL ($failed tests failed, $jobs_failed jobs failed)"; exit 1; fi
    if [ $require = yes ]; then echo "RESULT: NO DEVICE with --require-gpu/--require-hardware: failing the run"; exit 2; fi
    echo "RESULT: NO DEVICE - nothing was proved on a GPU (the build and the CPU paths only)"
    exit 2
fi
if [ $hardware = yes ] && [ $software_used = yes ]; then
    echo "RESULT: FAIL (--require-hardware: the adapter picked is a software one)"
    exit 1
fi
if [ $require = yes ] && [ $noadapter_skips -gt 0 ]; then
    echo "RESULT: FAIL (--require-gpu/--require-hardware: $noadapter_skips GPU tests were SKIPPED for want of an adapter)"
    exit 1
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
