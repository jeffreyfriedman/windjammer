#!/usr/bin/env bash
# Fixtures for scripts/ci/fmt-pr-hunks.sh. Builds a throwaway crate, then runs the
# exact workflow command (bash scripts/ci/fmt-pr-hunks.sh origin/next/v0.50.0 HEAD)
# on one scratch branch per case and checks the exit code.
#   SCRIPT=path/to/fmt-pr-hunks.sh bash fmt-pr-hunks-selftest.sh
# Exit 0 when every case matches its expected code.
set -u
SCRIPT="${SCRIPT:-$(cd "$(dirname "$0")/.." && pwd)/fmt-pr-hunks.sh}"
[ -f "$SCRIPT" ] || { echo "no script at $SCRIPT"; exit 2; }
T="$(mktemp -d "${TMPDIR:-/tmp}/fmt-selftest.XXXXXX")" || exit 2
trap 'rm -rf "$T"' EXIT
mkdir "$T/repo" && cd "$T/repo" || exit 2
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
git init -q . && git checkout -q -b main
mkdir -p src scripts/ci
cp "$SCRIPT" scripts/ci/fmt-pr-hunks.sh
printf '[package]\nname = "t"\nversion = "0.1.0"\nedition = "2021"\n' > Cargo.toml
filler() { for i in $(seq 1 20); do printf 'pub fn f%s_%s() -> i32 {\n    %s\n}\n\n' "$1" "$i" "$i"; done; }
{ echo 'pub fn   dirty( )->i32{1}'; echo; filler a; } > src/a.rs
filler b > src/b.rs
printf 'pub mod a;\npub mod b;\n' > src/lib.rs
git add -A && git commit -qm base
git update-ref refs/remotes/origin/next/v0.50.0 HEAD
fails=0
CMD='bash scripts/ci/fmt-pr-hunks.sh origin/next/v0.50.0 HEAD'
# check NAME EXPECTED_RC [CMD-override]: commits the working tree changes, runs, resets.
check() {
  local name="$1" want="$2" cmd="${3:-$CMD}" rc
  git add -A && git commit -qm "$name"
  eval "$cmd" > "$T/out.txt" 2>&1; rc=$?
  if [ "$rc" -eq "$want" ]; then printf 'PASS %-34s exit=%s (want %s)  %s\n' "$name" "$rc" "$want" "$(grep -o 'fmt-pr-hunks: files=.*' "$T/out.txt" | tail -1)"
  else printf 'FAIL %-34s exit=%s (want %s)\n' "$name" "$rc" "$want"; sed 's/^/    /' "$T/out.txt" | tail -12; fails=$((fails + 1)); fi
  git checkout -q main && git branch -q -D "$name" 2>/dev/null
}
branch() { git checkout -q -b "$1" main; }
BAD='pub fn   bad( )->i32{8}'
SHIM="$T/shim"; mkdir -p "$SHIM"
# cargo shim: real cargo fmt, then print only the hunks of src/a.rs, a panic, and exit 101
cat > "$SHIM/cargo" <<'SH'
#!/usr/bin/env bash
REAL="$(PATH="${PATH#*:}" command -v cargo)"
if [ "${1:-}" = fmt ]; then
  "$REAL" "$@" 2>&1 | awk '/^Diff in /{keep = ($0 ~ /src\/a\.rs/)} keep'
  echo "thread 'main' panicked at rustfmt: simulated crash"
  exit 101
fi
exec "$REAL" "$@"
SH
chmod +x "$SHIM/cargo"
SHIMCMD="PATH=$SHIM:\$PATH $CMD"

branch a;  printf '\n%s\n' "$BAD" >> src/b.rs; check a 1
branch b;  printf '\n// note\n' >> src/a.rs; check b 0
branch c;  echo "$BAD" > src/c.rs; echo 'pub mod c;' >> src/lib.rs; check c 1
branch d;  echo '// n' >> src/a.rs; check d 2 'bash scripts/ci/fmt-pr-hunks.sh 0000000000000000000000000000000000000001 HEAD'
branch e;  sed -i.bak "1a\\
$BAD" src/a.rs && rm src/a.rs.bak; check e_bad_line_next_to_dirt 1
branch f;  sed -i.bak '1s/.*/pub fn dirty() -> i32 {\n    1\n}/' src/a.rs && rm src/a.rs.bak; printf '\n%s\n' "$BAD" >> src/a.rs; check f_fix_one_add_one 1
branch g;  printf '\n%s\n' "$BAD" >> src/a.rs; check g_bad_far_from_dirt 1
branch h;  git mv src/b.rs src/b2.rs; sed -i.bak 's/mod b;/mod b2;/' src/lib.rs && rm src/lib.rs.bak; printf '\n%s\n' "$BAD" >> src/b2.rs; check h_rename_add_bad 1
branch h2; git mv src/a.rs src/a2.rs; sed -i.bak 's/mod a;/mod a2;/' src/lib.rs && rm src/lib.rs.bak; check h2_rename_dirty_unchanged 0
branch i;  echo "$BAD" > "src/sp ace.rs"; printf '#[path = "sp ace.rs"]\npub mod sp;\n' >> src/lib.rs; check i_space_in_name 1
branch j;  echo "$BAD" > "src/é.rs"; printf '#[path = "é.rs"]\npub mod ee;\n' >> src/lib.rs; check j_non_ascii_name 1
branch k;  git rm -q src/b.rs; sed -i.bak '/mod b;/d' src/lib.rs && rm src/lib.rs.bak; check k_deleted_file 0
branch m1; printf '\n%s\n' "$BAD" >> src/b.rs; check m1_crash_hides_new_hunk 2 "$SHIMCMD"
branch m2; printf '\n// n\n' >> src/b.rs; check m2_crash_with_old_diffs 2 "$SHIMCMD"
[ "$fails" -eq 0 ] && echo "selftest: all cases passed" || echo "selftest: $fails case(s) FAILED"
[ "$fails" -eq 0 ]
