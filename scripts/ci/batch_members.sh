#!/bin/sh
# batch_members.sh: read and check a lane batch file (.ci/batch.txt) for .github/workflows/batch-lane.yml.
#   batch_members.sh BATCH_FILE [--tested REV] [--matrix MATRIX.json] > members.json
# BATCH_FILE lists the approved PRs one CI lane tests together, one per line:
#   PR_NUMBER HEAD_SHA        e.g.  1234 0123456789abcdef0123456789abcdef01234567
# Blank lines and lines starting with # are ignored. Rules (any break is a refusal, never a skipped line):
#   - exactly two fields, separated by spaces or tabs
#   - PR_NUMBER is a positive decimal without a leading zero; HEAD_SHA is a full 40-hex lowercase commit sha
#   - no PR and no sha listed twice; 1 to 10 members
#   - --tested REV: every HEAD_SHA is an ancestor of REV (the lane's tested tree), so the lane result covers it
#   - --matrix FILE: the offload matrix runs on Linux, macOS and Windows (ubuntu-*, macos-*, windows-* runners)
# Output: a JSON array [{"pr":N,"sha":"..."}] in file order.
# Exit: 0 ok, 2 malformed batch file, 3 a head not in the tested tree, 4 usage / unreadable input, 5 matrix misses an OS.
# Kept in sh + jq: it runs on a bare runner before any build. Must-fail fixture: selftest/batch_members_selftest.sh.
set -u
usage() { echo "usage: batch_members.sh BATCH_FILE [--tested REV] [--matrix MATRIX.json]" >&2; exit 4; }
[ $# -ge 1 ] || usage
file=$1; shift
tested=; matrix=
while [ $# -gt 0 ]; do
    case $1 in
        --tested) [ $# -ge 2 ] || usage; tested=$2; shift 2 ;;
        --matrix) [ $# -ge 2 ] || usage; matrix=$2; shift 2 ;;
        *) usage ;;
    esac
done
command -v jq >/dev/null 2>&1 || { echo "batch_members.sh: jq is required" >&2; exit 4; }
[ -f "$file" ] && [ -r "$file" ] || { echo "batch_members.sh: no readable batch file '$file'" >&2; exit 4; }

bad() { echo "batch_members.sh: $file line $1: $2" >&2; exit 2; }
n=0; lineno=0; prs=" "; shas=" "; json=
# the `|| [ -n "$line" ]` keeps a last line without a newline
while IFS= read -r line || [ -n "$line" ]; do
    lineno=$((lineno + 1))
    case $line in
        *"$(printf '\r')"*) bad "$lineno" "carriage return (write the file with LF line ends)" ;;
    esac
    trimmed=$(printf '%s' "$line" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')
    case $trimmed in ''|'#'*) continue ;; esac
    # split on spaces and tabs without globbing
    set -f
    # shellcheck disable=SC2086
    set -- $trimmed
    set +f
    [ $# -eq 2 ] || bad "$lineno" "want 'PR_NUMBER HEAD_SHA', found $# fields: $trimmed"
    pr=$1; sha=$2
    printf '%s' "$pr" | grep -Eq '^[1-9][0-9]{0,8}$' || bad "$lineno" "PR number '$pr' is not a positive decimal without a leading zero"
    printf '%s' "$sha" | grep -Eq '^[0-9a-f]{40}$' || bad "$lineno" "head sha '$sha' is not a full 40-hex lowercase sha"
    case $prs in *" $pr "*) bad "$lineno" "PR $pr is listed twice" ;; esac
    case $shas in *" $sha "*) bad "$lineno" "head sha $sha is listed twice" ;; esac
    prs="$prs$pr "; shas="$shas$sha "
    n=$((n + 1))
    [ "$n" -le 10 ] || bad "$lineno" "more than 10 members (a lane tests one batch of at most 10 PRs)"
    json="$json{\"pr\":$pr,\"sha\":\"$sha\"},"
done < "$file"
[ "$n" -ge 1 ] || { echo "batch_members.sh: $file lists no members" >&2; exit 2; }

if [ -n "$tested" ]; then
    git rev-parse --verify --quiet "$tested^{commit}" >/dev/null || { echo "batch_members.sh: --tested '$tested' is not a commit here" >&2; exit 4; }
    for sha in $shas; do
        git cat-file -e "$sha^{commit}" 2>/dev/null || { echo "batch_members.sh: head $sha is not in this clone (not merged into the tested tree)" >&2; exit 3; }
        git merge-base --is-ancestor "$sha" "$tested" || { echo "batch_members.sh: head $sha is not an ancestor of the tested tree $tested" >&2; exit 3; }
    done
fi

if [ -n "$matrix" ]; then
    [ -f "$matrix" ] || { echo "batch_members.sh: no matrix file '$matrix'" >&2; exit 4; }
    for os in ubuntu macos windows; do
        jq -e --arg p "$os-" '[.include[] | select(.os | startswith($p))] | length > 0' "$matrix" >/dev/null 2>&1 \
            || { echo "batch_members.sh: the matrix runs no $os-* shard (a batch lane tests Linux, macOS and Windows)" >&2; exit 5; }
    done
fi

printf '[%s]\n' "${json%,}" | jq -c .
