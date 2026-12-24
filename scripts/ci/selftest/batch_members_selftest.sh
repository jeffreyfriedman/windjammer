#!/bin/sh
# Must-fail fixture for scripts/ci/batch_members.sh (the batch file reader of .github/workflows/batch-lane.yml). Run from anywhere:
#   sh scripts/ci/selftest/batch_members_selftest.sh
# Builds a scratch git repo, then checks that a well-formed batch passes and that every malformed batch, a head outside the tested
# tree and a matrix missing an OS are refused with their exit class. Exit 0 only when every case behaves.
set -u
here=$(cd "$(dirname "$0")" && pwd)
S="$here/../batch_members.sh"
w=$(mktemp -d "${TMPDIR:-/tmp}/wj-batch-selftest.XXXXXX") || exit 4
trap 'rm -rf "$w"' EXIT
fail=0
g() { git -C "$w/repo" -c user.name=selftest -c user.email=selftest@example.invalid "$@"; }
mkdir "$w/repo" && g init -q && g checkout -q -b trunk
c() { echo "$1" > "$w/repo/f"; g add f; g commit -q -m "$1"; g rev-parse HEAD; }
base=$(c base)
g checkout -q -b pr1; a=$(c a)
g checkout -q trunk; g checkout -q -b pr2 "$base"; b=$(c b)
g checkout -q trunk; g merge -q --no-ff -m m1 pr1
g checkout -q -b stray "$base"; stray=$(c stray)
g checkout -q trunk
# the tested tree: trunk with pr1 and pr2 merged (resolve the f conflict by taking pr2's side)
g merge -q --no-ff -X theirs -m m2 pr2 >/dev/null 2>&1 || { echo "FAIL setup: cannot merge pr2"; exit 1; }
tested=$(g rev-parse HEAD)

# run CASE_NAME WANT_RC FILE_CONTENT [ARGS...]: writes the batch file, runs the script in the scratch repo, checks the exit code
run() {
    name=$1; want=$2; content=$3; shift 3
    printf '%s' "$content" > "$w/batch.txt"
    out=$(cd "$w/repo" && sh "$S" "$w/batch.txt" "$@" 2>&1); rc=$?
    if [ "$rc" = "$want" ]; then echo "PASS $name (rc $rc)"; else echo "FAIL $name: rc=$rc, want $want"; echo "$out" | sed 's/^/    /'; fail=1; fi
}
z40=0000000000000000000000000000000000000000
good=$(printf '# lane-1 batch\n\n101 %s\n\t102\t%s\n' "$a" "$b")
full='{"include":[{"os":"ubuntu-latest"},{"os":"windows-latest"},{"os":"macos-latest"}]}'
nowin='{"include":[{"os":"ubuntu-latest"},{"os":"macos-latest"}]}'
nomac='{"include":[{"os":"ubuntu-latest"},{"os":"windows-latest"}]}'
nolinux='{"include":[{"os":"windows-latest"},{"os":"macos-latest"}]}'
printf '%s' "$full" > "$w/full.json"; printf '%s' "$nowin" > "$w/nowin.json"
printf '%s' "$nomac" > "$w/nomac.json"; printf '%s' "$nolinux" > "$w/nolinux.json"

run ok-plain 0 "$good"
out=$(cd "$w/repo" && sh "$S" "$w/batch.txt")
[ "$out" = "[{\"pr\":101,\"sha\":\"$a\"},{\"pr\":102,\"sha\":\"$b\"}]" ] && echo "PASS ok-json" || { echo "FAIL ok-json: $out"; fail=1; }
run ok-tested-matrix 0 "$good" --tested "$tested" --matrix "$w/full.json"
run ok-no-final-newline 0 "101 $a"
# malformed: exit 2
run bad-empty 2 ""
run bad-only-comments 2 "# nothing
"
run bad-one-field 2 "101
"
run bad-three-fields 2 "101 $a extra
"
run bad-short-sha 2 "101 ${a%?}
"
run bad-upper-sha 2 "101 $(printf '%s' "$a" | tr 'a-f' 'A-F')
"
run bad-pr-zero 2 "0 $a
"
run bad-pr-leading-zero 2 "0101 $a
"
run bad-pr-negative 2 "-1 $a
"
run bad-pr-hash 2 "#101x $a
x101 $a
"
run bad-dup-pr 2 "101 $a
101 $b
"
run bad-dup-sha 2 "101 $a
102 $a
"
run bad-crlf 2 "$(printf '101 %s\r\n' "$a")"
eleven=; i=1; while [ $i -le 11 ]; do eleven="$eleven$i $(printf '%040x' $i)
"; i=$((i + 1)); done
run bad-eleven 2 "$eleven"
ten=; i=1; while [ $i -le 10 ]; do ten="$ten$i $(printf '%040x' $i)
"; i=$((i + 1)); done
run ok-ten 0 "$ten"
# a head outside the tested tree: exit 3
run bad-not-ancestor 3 "101 $a
103 $stray
" --tested "$tested"
run bad-unknown-sha 3 "101 $z40
" --tested "$tested"
# the matrix must cover Linux, macOS and Windows: exit 5
run bad-matrix-no-windows 5 "$good" --matrix "$w/nowin.json"
run bad-matrix-no-macos 5 "$good" --matrix "$w/nomac.json"
run bad-matrix-no-linux 5 "$good" --matrix "$w/nolinux.json"
# usage: exit 4
out=$(sh "$S" "$w/missing.txt" 2>&1); rc=$?
[ $rc = 4 ] && echo "PASS bad-missing-file (rc 4)" || { echo "FAIL bad-missing-file: rc=$rc"; fail=1; }
run bad-unknown-flag 4 "$good" --frob x
run bad-tested-not-commit 4 "$good" --tested "$z40"
exit $fail
