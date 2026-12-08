#!/bin/sh
# zero-test-gate.sh: fails if any script under scripts/ runs `cargo test|mutants ... -- <filter>` without the
# zero-test guard (a filter matching 0 tests exits 0 and would count as a pass). A .sh file is guarded when it
# sources lib/test-count.sh; a .wj file when it counts passed tests (passed_in / passed_count).
# Usage: zero-test-gate.sh [SCRIPTS_DIR]   (default: the scripts/ directory this file lives in)
D=${1:-$(cd "$(dirname "$0")/.." && pwd)}
bad=0
for f in $(find "$D" \( -name '*.sh' -o -name '*.wj' \) -not -path '*/lib/*' -not -path '*/node_modules/*' | sort); do
    # a filtered call: cargo test|mutants, then ` -- word`, ` -- "..."`, ` -- $x`, or a trailing ` -- \`
    hits=$(grep -nE 'cargo[ "]+(test|mutants)' "$f" | grep -vE '^[0-9]+:[[:space:]]*(#|//)' \
        | grep -E -- '-- +["$A-Za-z_]|--[[:space:]]*\\?$' )
    [ -n "$hits" ] || continue
    case "$f" in
        *.sh) grep -q 'test-count.sh' "$f" && continue ;;
        *.wj) grep -qE 'passed_in|passed_count' "$f" && continue ;;
    esac
    echo "UNGUARDED filtered test run in $f (route it through scripts/lib/test-count.sh):"
    echo "$hits" | cut -c1-160 | sed 's/^/    /'
    bad=1
done
[ "$bad" -eq 0 ] && echo "zero-test gate: ok"
[ "$bad" -eq 0 ]
