#!/bin/sh
# Gate for scripts/wj/ci.sh's stale-wj check. The fake wj copies the real contract: `run --help` never prints the notice; a
# `run --interpret <probe>` prints it on stderr (unless WJ_NO_STALE_WARN is set, as the real wj does); any other run executes
# the script. Cases: selftest refuses a stale wj, harness subcommands warn and continue, a clean wj passes, the override works,
# a missing wj and a failing probe refuse, "older than this checkout" counts, and an exported WJ_NO_STALE_WARN does not blind it.
# With WJ_STALE_PROBE_REAL=<a wj known to be stale for this checkout> the probe is also pinned to the real binary.
here=$(cd "$(dirname "$0")" && pwd)
ci="$here/../wj/ci.sh"
d=$(mktemp -d "${TMPDIR:-/tmp}/ci-stale-wj.XXXXXX") || exit 2
trap 'rm -rf "$d"' EXIT
fake() { # name phrase probe_rc
    cat > "$d/$1" <<FAKE
#!/bin/sh
case "\$*" in
  *main.wj*) [ -z "\${WJ_NO_STALE_WARN:-}" ] && [ -n "$2" ] && echo "wj: this wj (commit x) is $2 (y); run install-dev" >&2; exit $3 ;;
  *--help*) echo usage; exit 0 ;;
  *) echo RAN; exit 0 ;;
esac
FAKE
    chmod +x "$d/$1"
}
fake stale "not built from this checkout's sources" 0
fake older "older than this checkout" 0
fake clean "" 0
fake broken "" 1
unset WJ_ALLOW_STALE_WJ WJ_NO_STALE_WARN
fail=0
check() { # label want_rc want_text_in_output got_rc output [must_not_contain]
    if [ "$4" = "$2" ] && { [ -z "$3" ] || printf '%s' "$5" | grep -q "$3"; } && { [ -z "$6" ] || ! printf '%s' "$5" | grep -q "$6"; }; then
        echo "PASS $1"
    else
        echo "FAIL $1 (rc=$4 want $2; output: $5)"; fail=1
    fi
}
o=$(WJ="$d/stale" sh "$ci" selftest 2>&1); check "selftest with a stale wj is refused (exit 3, script not run)" 3 "refusing selftest" $? "$o" RAN
o=$(WJ="$d/older" sh "$ci" selftest 2>&1); check "selftest with an 'older than this checkout' wj is refused" 3 "refusing selftest" $? "$o" RAN
o=$(WJ="$d/clean" sh "$ci" selftest 2>&1); check "selftest with a clean wj runs the script" 0 RAN $? "$o" warning
o=$(WJ_ALLOW_STALE_WJ=1 WJ="$d/stale" sh "$ci" selftest 2>&1); check "WJ_ALLOW_STALE_WJ=1 overrides the refusal" 0 RAN $? "$o"
o=$(WJ="$d/stale" sh "$ci" list 2>&1); check "a harness subcommand with a stale wj warns and continues" 0 "warning: .*only drives the harness" $? "$o"
echo "$o" | grep -q RAN && echo "PASS ... and the script ran" || { echo "FAIL the script did not run after the warning"; fail=1; }
o=$(WJ="$d/nonexistent" sh "$ci" selftest 2>&1); check "a missing wj is refused with a clear message" 3 "no wj at" $? "$o"
o=$(WJ="$d/broken" sh "$ci" selftest 2>&1); check "a probe that fails is refused, not passed" 3 "probe run" $? "$o" RAN
o=$(WJ_NO_STALE_WARN=1 WJ="$d/stale" sh "$ci" selftest 2>&1); check "an exported WJ_NO_STALE_WARN does not blind the probe" 3 "refusing selftest" $? "$o" RAN
if [ -n "${WJ_STALE_PROBE_REAL:-}" ]; then
    o=$(WJ="$WJ_STALE_PROBE_REAL" sh "$ci" selftest 2>&1); check "the real stale wj ($WJ_STALE_PROBE_REAL) is refused" 3 "refusing selftest" $? "$o"
else
    echo "SKIP real-binary pin: set WJ_STALE_PROBE_REAL=<a wj built from other sources than this checkout>"
fi
exit $fail
