#!/bin/sh
# Gate for scripts/wj/ci.sh: a wj that says it is not built from this checkout must be refused (exit 3), a clean wj must run
# the script, and WJ_ALLOW_STALE_WJ=1 must override. Uses fake wj scripts; no real wj needed.
here=$(cd "$(dirname "$0")" && pwd)
ci="$here/../wj/ci.sh"
d=$(mktemp -d "${TMPDIR:-/tmp}/ci-stale-wj.XXXXXX") || exit 2
trap 'rm -rf "$d"' EXIT
printf '#!/bin/sh\necho "wj: this wj (commit x) is not built from this checkout'"'"'s sources (y); run install-dev" >&2\n[ "$1" = run ] && [ "$2" = --interpret ] && echo RAN\nexit 0\n' > "$d/stale"
printf '#!/bin/sh\n[ "$1" = run ] && [ "$2" = --interpret ] && echo RAN\nexit 0\n' > "$d/clean"
chmod +x "$d/stale" "$d/clean"
fail=0
out=$(WJ="$d/stale" sh "$ci" x 2>&1); rc=$?
if [ "$rc" = 3 ] && ! echo "$out" | grep -q RAN; then echo "PASS stale wj is refused (exit 3, script not run)"; else echo "FAIL stale wj: rc=$rc out=$out"; fail=1; fi
out=$(WJ="$d/clean" sh "$ci" x 2>&1); rc=$?
if [ "$rc" = 0 ] && echo "$out" | grep -q RAN; then echo "PASS clean wj runs the script"; else echo "FAIL clean wj: rc=$rc out=$out"; fail=1; fi
out=$(WJ_ALLOW_STALE_WJ=1 WJ="$d/stale" sh "$ci" x 2>&1); rc=$?
if [ "$rc" = 0 ] && echo "$out" | grep -q RAN; then echo "PASS WJ_ALLOW_STALE_WJ=1 overrides"; else echo "FAIL override: rc=$rc out=$out"; fail=1; fi
exit $fail
