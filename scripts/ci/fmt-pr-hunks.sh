#!/usr/bin/env bash
# fmt-pr-hunks.sh BASE_REF [HEAD_REF]
#
# Pull-request formatting gate: fail only on unformatted rustfmt hunks that the
# PR ADDS, not on hunks that already exist on the base branch.
#
# For every .rs file the PR changes (added, modified, or renamed), count the
# `cargo fmt --check` hunks at the merge-base and at HEAD. A file fails when its
# head count exceeds its base count (a brand-new file has base count 0, so any
# hunk fails). Print the file and the hunk lines for every failure and exit 1.
#
# Fails closed: any rustfmt error, an uncomputable merge-base, or unexpected
# rustfmt output exits non-zero. Never passes by default.
#
# Needs enough git history to compute the merge-base (checkout fetch-depth: 0).
# Final line on success or failure:
#   fmt-pr-hunks: files=N base_hunks=X head_hunks=Y added=Z
set -u -o pipefail

die() { echo "fmt-pr-hunks: ERROR: $*" >&2; exit 2; }

BASE_REF="${1:-}"
HEAD_REF="${2:-HEAD}"
[ -n "$BASE_REF" ] || die "usage: fmt-pr-hunks.sh BASE_REF [HEAD_REF]"

head_sha="$(git rev-parse --verify --quiet "${HEAD_REF}^{commit}")" || die "cannot resolve head '$HEAD_REF'"
base_tip="$(git rev-parse --verify --quiet "${BASE_REF}^{commit}")" || die "cannot resolve base '$BASE_REF'"
merge_base="$(git merge-base "$base_tip" "$head_sha")" || die "cannot compute merge-base of '$BASE_REF' and '$HEAD_REF' (shallow clone?)"
[ -n "$merge_base" ] || die "empty merge-base"
echo "fmt-pr-hunks: base=$BASE_REF($base_tip) merge_base=$merge_base head=$head_sha"

work="$(mktemp -d "${TMPDIR:-/tmp}/fmt-pr-hunks.XXXXXX")" || die "mktemp failed"
trap 'rm -rf "$work"' EXIT
work="$(cd "$work" && pwd -P)"
mkdir "$work/base" "$work/head" || die "mkdir failed"

# Changed .rs files: "<status>\t<path>[\t<newpath>]"; renames keep their old path as the base.
git diff --name-status -M --diff-filter=AMR "$merge_base" "$head_sha" -- '*.rs' > "$work/changed.txt" \
  || die "git diff failed"
# Lines of "headpath<TAB>basepath"
awk -F'\t' '$1 ~ /^R/ { print $3 "\t" $2; next } { print $2 "\t" $2 }' "$work/changed.txt" > "$work/pairs.txt"
nfiles="$(wc -l < "$work/pairs.txt" | tr -d ' ')"

# Fixed-format summary even when nothing changed.
if [ "$nfiles" -eq 0 ]; then
  echo "fmt-pr-hunks: files=0 base_hunks=0 head_hunks=0 added=0"
  exit 0
fi

git archive "$merge_base" | tar -x -C "$work/base" || die "cannot extract merge-base tree"
git archive "$head_sha" | tar -x -C "$work/head" || die "cannot extract head tree"

# run_fmt DIR OUT : writes normalized "relpath<TAB>line" per hunk to OUT and raw output to OUT.raw
run_fmt() {
  local dir="$1" out="$2" rc
  ( cd "$dir" && cargo fmt --all -- --check --color never ) > "$out.raw" 2>&1
  rc=$?
  if grep -q '^error' "$out.raw"; then
    cat "$out.raw" >&2; die "rustfmt reported an error in $dir"
  fi
  if ! grep -E '^Diff in ' "$out.raw" \
      | sed -E 's/^Diff in //; s/ at line ([0-9]+):$/:\1:/' \
      | sed -E "s#^$dir/##" \
      | sed -E 's/^(.*):([0-9]+):$/\1\t\2/' > "$out.tmp"; then
    :   # no Diff lines (grep rc=1) is handled below
  fi
  if [ "$rc" -eq 0 ]; then
    [ ! -s "$out.tmp" ] || die "cargo fmt exited 0 but printed diffs in $dir"
  else
    if [ ! -s "$out.tmp" ]; then
      cat "$out.raw" >&2; die "cargo fmt exited $rc without parseable diffs in $dir"
    fi
  fi
  # every normalized line must be "path<TAB>number"
  if grep -qvE $'^[^\t]+\t[0-9]+$' "$out.tmp"; then
    cat "$out.tmp" >&2; die "unparseable hunk header in $dir"
  fi
  mv "$out.tmp" "$out"
}
run_fmt "$work/base" "$work/base.hunks"
run_fmt "$work/head" "$work/head.hunks"

fail=0; tb=0; th=0; added=0
while IFS=$'\t' read -r hp bp; do
  b="$(awk -F'\t' -v p="$bp" '$1==p' "$work/base.hunks" | wc -l | tr -d ' ')"
  h="$(awk -F'\t' -v p="$hp" '$1==p' "$work/head.hunks" | wc -l | tr -d ' ')"
  tb=$((tb + b)); th=$((th + h))
  if [ "$h" -gt "$b" ]; then
    added=$((added + h - b)); fail=1
    echo "FAIL $hp: base_hunks=$b head_hunks=$h"
    # print this file's hunks from the raw rustfmt output
    awk -v f="$work/head/$hp" '
      /^Diff in / { show = (index($0, "Diff in " f ":") == 1 || index($0, "Diff in " f " at line") == 1) }
      show { print "    " $0 }' "$work/head.hunks.raw"
  fi
done < "$work/pairs.txt"

echo "fmt-pr-hunks: files=$nfiles base_hunks=$tb head_hunks=$th added=$added"
if [ "$fail" -ne 0 ]; then
  echo "fmt-pr-hunks: FAILED: run 'cargo fmt' on the files listed above" >&2
  exit 1
fi
exit 0
