#!/bin/sh
# zero-test-gate.sh: fails on any CALL SITE under scripts/ that runs `cargo test|mutants|llvm-cov ... -- <filter>`
# without the zero-test guard (a filter matching 0 tests exits 0 and would count as a pass).
#   .sh: the call must write its output to a log (`>LOG` or `tee LOG`) and a later line must run
#        tc_require LOG or tc_sum LOG (lib/test-count.sh), the very same LOG text.
#   .wj: a passed_in / passed_count call within the 10 lines after the call.
#   Either: `zero-test-ok: REASON` on the call line or the line above exempts one call (state why).
# Usage: zero-test-gate.sh [SCRIPTS_DIR]   (default: the scripts/ directory this file lives in)
D=${1:-$(cd "$(dirname "$0")/.." && pwd)}
bad=0
for f in $(find "$D" \( -name '*.sh' -o -name '*.wj' \) -not -path '*/lib/*' | sort); do
    grep -nE 'cargo[ "]+(test|mutants|llvm-cov)' "$f" | grep -vE '^[0-9]+:[[:space:]]*(#|//)' \
        | grep -E -- '-- +["$A-Za-z_]|--[[:space:]]*\\?$' > "${TMPDIR:-/tmp}/zt-gate.$$" || continue
    while IFS= read -r hit; do
        n=${hit%%:*}; line=${hit#*:}; ok=0
        prev=$(sed -n "$((n - 1))p" "$f")
        case "$line$prev" in *zero-test-ok:*) ok=1 ;; esac
        if [ $ok = 0 ]; then
            case "$f" in
            *.wj) sed -n "$n,$((n + 10))p" "$f" | grep -qE 'passed_in|passed_count' && ok=1 ;;
            *.sh)
                # the log: the target of the first `>FILE` (not /dev/null, not an fd dup) or `tee FILE`
                log=$(printf '%s\n' "$line" | sed -nE 's/.*(tee +|[^&0-9>]>) *"?([^" ;|&]+)"?.*/\2/p' | head -1)
                if [ -n "$log" ] && [ "$log" != /dev/null ]; then
                    sed -n "$n,\$p" "$f" | grep -E 'tc_(require|sum)' | grep -qF -- "$log" && ok=1
                fi ;;
            esac
        fi
        if [ $ok = 0 ]; then
            echo "UNGUARDED filtered test run at $f:$n (send its output to a log and run tc_require LOG; lib/test-count.sh)"
            echo "    $line" | cut -c1-160
            bad=1
        fi
    done < "${TMPDIR:-/tmp}/zt-gate.$$"
    rm -f "${TMPDIR:-/tmp}/zt-gate.$$"
done
[ "$bad" -eq 0 ] && echo "zero-test gate: ok"
[ "$bad" -eq 0 ]
