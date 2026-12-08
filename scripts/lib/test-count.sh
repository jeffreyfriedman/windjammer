#!/bin/sh
# test-count.sh: a test filter that matches 0 tests must never count as a pass (a gate hole: on native Windows the
# gpu_worker_route tests are compiled out, `cargo test -- gpu_worker_route` runs 0 tests and exits 0).
# Portable POSIX sh (macOS bash 3.2, Linux, Git Bash); no clone path assumed.
#
# Source it:   . "$SCRIPT_DIR/lib/test-count.sh"
#   tc_sum FILE                       prints the sum of N over every "test result: ok. N passed" line in FILE
#   tc_require FILE [--allow-empty R] returns 0 if the sum is > 0; with 0 tests it returns 1 and says so, unless
#                                     --allow-empty R is given: then it prints "NOT RUN (R)" and returns 0
# Run it:      test-count.sh [--allow-empty REASON] FILE|-     (same exit codes)
tc_sum() {
    if [ "${1:-}" = "-" ]; then set -- /dev/stdin; fi
    tr -d '\r' < "$1" | awk '/test result: ok\./ {
        for (i = 1; i < NF; i++) if ($(i + 1) ~ /^passed/) s += $i
    } END { print s + 0 }'
}
tc_require() {
    tc_file=$1; tc_reason=
    if [ "${2:-}" = "--allow-empty" ]; then tc_reason=${3:-no reason given}; fi
    tc_n=$(tc_sum "$tc_file")
    if [ "$tc_n" -gt 0 ] 2>/dev/null; then return 0; fi
    if [ -n "$tc_reason" ]; then echo "NOT RUN ($tc_reason)"; return 0; fi
    echo "FAIL: 0 tests ran (the filter matched nothing); pass --allow-empty REASON if that is expected" >&2
    return 1
}
case "$(basename "$0")" in
    test-count.sh) tc_require "$@" ;;
esac
