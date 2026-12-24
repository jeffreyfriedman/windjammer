#!/bin/sh
# ci.sh: front door of scripts/wj/ci.wj (offload long suites to GitHub-hosted runners; docs/dev/offload-ci.md).
# Sets the checkout that holds the tooling, finds the ecosystem packages, and runs the interpreted script.
here=$(cd "$(dirname "$0")" && pwd)
WJ_CI_ROOT=${WJ_CI_ROOT:-$(cd "$here/../.." && pwd)}
export WJ_CI_ROOT
if [ -z "${WJ_ECOSYSTEM:-}" ] && [ ! -d "$WJ_CI_ROOT/windjammer-ecosystem" ]; then
    common=$(git -C "$WJ_CI_ROOT" rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || common=
    if [ -n "$common" ]; then
        cand=$(dirname "$(dirname "$common")")/windjammer-ecosystem
        [ -d "$cand" ] && WJ_ECOSYSTEM=$cand && export WJ_ECOSYSTEM
    fi
    # No checkout anywhere: the snapshot this repository carries has every package function ci.wj uses, so a lone clone works. Only for
    # ci.wj: other scripts here use newer functions than the snapshot has, so wj.toml keeps naming a real checkout.
    if [ -z "${WJ_ECOSYSTEM:-}" ] && [ -d "$WJ_CI_ROOT/tests/drift_corpus/eco" ]; then
        WJ_ECOSYSTEM=$WJ_CI_ROOT/tests/drift_corpus/eco
        export WJ_ECOSYSTEM
    fi
fi
# A wj built from other sources than this checkout runs this tree's scripts with other semantics. Judge it with a real run (the
# stale notice is printed by `wj run`, never by --help) from the checkout root, with the silencing switch cleared:
# `selftest` refuses a stale wj (set WJ=<path of a wj built from the tested sha>; WJ_ALLOW_STALE_WJ=1 overrides); every other
# subcommand only drives git, gh and tickets, so it warns and continues.
wj=${WJ:-wj}
command -v "$wj" >/dev/null 2>&1 || { echo "ci.sh: no wj at '$wj' (set WJ=<path> or put wj on PATH)" >&2; exit 3; }
probe_dir=$(mktemp -d "${TMPDIR:-/tmp}/ci-sh-probe.XXXXXX") || { echo "ci.sh: cannot make a probe directory" >&2; exit 3; }
trap 'rm -rf "$probe_dir"' EXIT
printf 'fn main() {\n}\n' > "$probe_dir/main.wj"
probe=$(cd "$WJ_CI_ROOT" && env -u WJ_NO_STALE_WARN "$wj" run --interpret "$probe_dir/main.wj" 2>&1 >/dev/null)
probe_rc=$?
rm -rf "$probe_dir"
trap - EXIT
if [ "$probe_rc" != 0 ]; then
    echo "ci.sh: the probe run of $wj failed (exit $probe_rc), so its staleness cannot be judged: $probe" >&2
    exit 3
fi
stale=$(printf '%s\n' "$probe" | grep -E 'is not built from this checkout|older than this checkout' | head -1)
if [ -n "$stale" ]; then
    case "${1:-}" in
        selftest)
            if [ -z "${WJ_ALLOW_STALE_WJ:-}" ]; then
                echo "ci.sh: refusing selftest: $wj is not built from this checkout's sources ($stale). Build one from the tested sha and set WJ=<path>; WJ_ALLOW_STALE_WJ=1 overrides." >&2
                exit 3
            fi ;;
        *) echo "ci.sh: warning: $wj is not built from this checkout's sources; '${1:-}' only drives the harness, continuing." >&2 ;;
    esac
fi
case "$("$wj" --version 2>&1)" in *"commit unknown"*) echo "ci.sh: warning: $wj reports no commit, so its staleness cannot be judged" >&2 ;; esac
exec "$wj" run --interpret "$here/ci.wj" "$@"
