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
exec "${WJ:-wj}" run --interpret "$here/ci.wj" "$@"
