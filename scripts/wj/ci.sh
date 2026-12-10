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
fi
# A wj built from other sources than this checkout silently runs other scripts' semantics: refuse it (set WJ= to a wj built
# from the tested sha, or WJ_ALLOW_STALE_WJ=1 to accept the risk knowingly). The wj itself prints the staleness notice on stderr.
stale=$(cd "$WJ_CI_ROOT" && "${WJ:-wj}" run --help 2>&1 >/dev/null | grep -c 'is not built from this checkout\|older than this checkout')
if [ "${stale:-0}" != "0" ] && [ -z "${WJ_ALLOW_STALE_WJ:-}" ]; then
    echo "ci.sh: refusing to run: the wj on PATH (${WJ:-wj}) is not built from this checkout's sources. Build one from the tested sha and put it first on PATH or set WJ=<path>; WJ_ALLOW_STALE_WJ=1 overrides." >&2
    exit 3
fi
exec "${WJ:-wj}" run --interpret "$here/ci.wj" "$@"
