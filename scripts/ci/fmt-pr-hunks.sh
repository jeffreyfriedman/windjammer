#!/usr/bin/env bash
# fmt-pr-hunks.sh BASE_REF [HEAD_REF]
#
# Pull-request formatting gate: fail on unformatted rustfmt hunks that the PR
# ADDS, not on hunks that already exist on the base branch.
#
# 1. The added line ranges of every changed .rs file come from `git diff -U0`
#    between the merge-base and HEAD (a new file is all added lines; a rename
#    is compared with its old path).
# 2. `cargo fmt --all -- --check` runs on the merge-base tree and the head
#    tree. Each rustfmt hunk at the head touches the source lines it removes
#    (and the lines next to a pure insertion).
# 3. A head hunk that touches an added line fails the gate: its file and hunk
#    lines are printed and the script exits 1. Hunks on lines the PR did not
#    add, including old hunks the PR left alone, never fail.
#
# Fails closed (exit 2): an unresolvable ref, an uncomputable merge-base, a
# rustfmt exit code other than 0 or 1, "panicked" or an error line in rustfmt
# output, output that does not parse, or any failed helper command.
# Needs enough git history for the merge-base (checkout fetch-depth: 0).
# Last line, on pass or fail:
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
work="$(cd "$work" && pwd -P)" || die "cannot resolve work dir"

G=(git -c core.quotePath=false)
GL=(git --literal-pathspecs -c core.quotePath=false)

# NUL-separated "status path [newpath]" list; paths are never C-quoted this way.
"${G[@]}" diff -z --name-status -M --diff-filter=AMR "$merge_base" "$head_sha" -- '*.rs' > "$work/changed.z" \
  || die "git diff --name-status failed"

: > "$work/ranges.txt"   # head_path <TAB> first_added_line <TAB> last_added_line
: > "$work/basepaths.txt"
nfiles=0
while IFS= read -r -d '' st; do
  case "$st" in
    R*|C*)
      IFS= read -r -d '' old || die "truncated name-status output"
      IFS= read -r -d '' new || die "truncated name-status output" ;;
    *)
      IFS= read -r -d '' new || die "truncated name-status output"
      old="$new" ;;
  esac
  case "$new$old" in *$'\t'*|*$'\n'*) die "path with a tab or newline is not supported: $new" ;; esac
  nfiles=$((nfiles + 1))
  printf '%s\n' "$old" >> "$work/basepaths.txt"
  printf '%s\t0\t-1\n' "$new" >> "$work/ranges.txt"   # marks the file as changed
  if [ "$st" = "A" ]; then
    printf '%s\t1\t2147483647\n' "$new" >> "$work/ranges.txt"
    continue
  fi
  "${GL[@]}" diff -U0 -M --no-color "$merge_base" "$head_sha" -- "$old" "$new" > "$work/file.diff" \
    || die "git diff -U0 failed for $new"
  awk -v p="$new" '
    /^@@ / {
      for (i = 1; i <= NF; i++) if ($i ~ /^\+/) {
        s = substr($i, 2); n = 1; k = index(s, ",")
        if (k) { n = substr(s, k + 1) + 0; s = substr(s, 1, k - 1) }
        s += 0
        if (n > 0) printf "%s\t%d\t%d\n", p, s, s + n - 1
        break
      }
    }' "$work/file.diff" >> "$work/ranges.txt" || die "cannot parse diff for $new"
done < "$work/changed.z"

if [ "$nfiles" -eq 0 ]; then
  echo "fmt-pr-hunks: files=0 base_hunks=0 head_hunks=0 added=0"
  exit 0
fi

mkdir "$work/base" "$work/head" || die "mkdir failed"
git archive "$merge_base" | tar -x -C "$work/base" || die "cannot extract merge-base tree"
git archive "$head_sha" | tar -x -C "$work/head" || die "cannot extract head tree"

# run_fmt DIR OUT: raw rustfmt output in OUT. Only exit codes 0 (clean) and 1 (diffs) are valid.
run_fmt() {
  local dir="$1" out="$2" rc
  ( cd "$dir" && cargo fmt --all -- --check --color never ) > "$out" 2>&1
  rc=$?
  if [ "$rc" -ne 0 ] && [ "$rc" -ne 1 ]; then
    cat "$out" >&2; die "cargo fmt exited $rc in $dir"
  fi
  grep -qE "^(error|thread .*panicked)" "$out"; grc=$?
  if [ "$grc" -eq 0 ]; then cat "$out" >&2; die "rustfmt reported an error or panic in $dir"; fi
  [ "$grc" -eq 1 ] || die "grep failed on rustfmt output"
  grep -q '^Diff in ' "$out"; grc=$?
  [ "$grc" -le 1 ] || die "grep failed on rustfmt output"
  if [ "$rc" -eq 0 ] && [ "$grc" -eq 0 ]; then die "cargo fmt exited 0 but printed diffs in $dir"; fi
  if [ "$rc" -eq 1 ] && [ "$grc" -eq 1 ]; then cat "$out" >&2; die "cargo fmt exited 1 without parseable diffs in $dir"; fi
}
run_fmt "$work/base" "$work/base.raw"
run_fmt "$work/head" "$work/head.raw"

# Parses "Diff in PATH:LINE:" (or "... at line N:"), prints path<TAB>line, empty on failure.
cat > "$work/hdr.awk" <<'AWK'
function parse_hdr(line, dir,    s, t) {
  s = line; sub(/^Diff in /, "", s)
  if (match(s, /:[0-9]+:$/)) { hpath = substr(s, 1, RSTART - 1); hstart = substr(s, RSTART + 1, RLENGTH - 2) + 0 }
  else if (match(s, / at line [0-9]+:$/)) { hpath = substr(s, 1, RSTART - 1); hstart = substr(s, RSTART + 9) + 0 }
  else return 0
  if (index(hpath, dir) != 1) return 0
  hpath = substr(hpath, length(dir) + 1)
  if (hpath == "" || substr(hpath, 1, 1) == "/") return 0
  return 1
}
AWK

base_hunks="$(awk -F'\t' -v dir="$work/base/" -f "$work/hdr.awk" -f /dev/stdin "$work/basepaths.txt" "$work/base.raw" <<'AWK'
FNR == NR { want[$1] = 1; next }
/^Diff in / { if (!parse_hdr($0, dir)) { print "BAD" > "/dev/stderr"; bad = 1; exit 3 } if (hpath in want) n++ }
END { if (bad) exit 3; print n + 0 }
AWK
)" || die "cannot parse base rustfmt output"

# Head: map each hunk to the source lines it touches and test them against the added ranges.
awk -F'\t' -v dir="$work/head/" -v counts="$work/counts.txt" -f "$work/hdr.awk" -f /dev/stdin "$work/ranges.txt" "$work/head.raw" > "$work/fail.txt" <<'AWK'
FNR == NR { rs[$1] = rs[$1] " " $2 "," $3; next }
function flush(    i, n, a, b, l, hit) {
  if (!inh) return
  inh = 0
  if (!(path in rs)) return
  total++
  hit = 0
  n = split(rs[path], a, " ")
  for (i = 1; i <= n; i++) {
    split(a[i], b, ",")
    for (l in touched) if ((l + 0) >= (b[1] + 0) && (l + 0) <= (b[2] + 0)) hit = 1
  }
  if (hit) { added++; print "FAIL " path ":" start; print text }
}
/^Diff in / {
  flush()
  if (!parse_hdr($0, dir)) { print "unparseable hunk header: " $0 > "/dev/stderr"; bad = 1; exit 3 }
  path = hpath; start = hstart; old = hstart; inh = 1; text = "    " $0
  delete touched
  next
}
inh {
  text = text "\n    " $0
  c = substr($0, 1, 1)
  if (c == " ") old++
  else if (c == "-") { touched[old] = 1; old++ }
  else if (c == "+") { touched[old - 1] = 1; touched[old] = 1 }
  next
}
END { if (bad) exit 3; flush(); printf "%d %d\n", total + 0, added + 0 > counts }
AWK
[ $? -eq 0 ] || die "cannot parse head rustfmt output"
[ -s "$work/counts.txt" ] || die "no counts produced"
read -r head_hunks added < "$work/counts.txt" || die "cannot read counts"

cat "$work/fail.txt"
echo "fmt-pr-hunks: files=$nfiles base_hunks=$base_hunks head_hunks=$head_hunks added=$added"
if [ "$added" -ne 0 ]; then
  echo "fmt-pr-hunks: FAILED: $added unformatted hunk(s) touch lines this PR added; run 'cargo fmt' on the files above" >&2
  exit 1
fi
exit 0
