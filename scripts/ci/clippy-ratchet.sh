#!/usr/bin/env bash
# Clippy ratchet: fails if the number of `cargo clippy --all-targets -- -D warnings` diagnostics for any
# lint rises above this OS's baseline, scripts/ci/clippy-baseline-<os>.toml (os = linux, macos or windows;
# a lint missing from the file, or a missing file, has baseline 0). Each OS has its own file because
# cfg(target_os) code differs, so the counts differ.
#   scripts/ci/clippy-ratchet.sh                check (runs clippy)
#   scripts/ci/clippy-ratchet.sh --from FILE    check against saved `--message-format=json` output
#   scripts/ci/clippy-ratchet.sh --os OS        use OS's baseline instead of the host's (linux|macos|windows)
#   scripts/ci/clippy-ratchet.sh --update       shrink only: lower baselines to the measured numbers, refuses to raise any
#   scripts/ci/clippy-ratchet.sh --rebase       reset baselines to the measured numbers (integrator only)
# A diagnostic is counted once per (lint, file, line, column), so lib and lib-test duplicates collapse.
# Every run prints the measured table, so a CI log is enough to seed another OS's file.
# Requires bash and jq (both preinstalled on GitHub's ubuntu, macos and windows runners). Same idea as scripts/update-architecture-baselines.sh: baselines in data files, numbers only go down.
set -euo pipefail
cd "$(dirname "$0")/../.."
mode=check; from=""; os=""
while [ $# -gt 0 ]; do
  case "$1" in
    --from) from=$2; shift ;;
    --os) [ $# -ge 2 ] || { echo "clippy-ratchet: --os needs a value" >&2; exit 2; }; os=$2; shift ;;
    --update) mode=update ;;
    --rebase) mode=rebase ;;
    *) echo "usage: $0 [--from FILE] [--os linux|macos|windows] [--update|--rebase]" >&2; exit 2 ;;
  esac
  shift
done
if [ -z "$os" ]; then
  case "$(uname -s)" in
    Linux*) os=linux ;;
    Darwin*) os=macos ;;
    MINGW*|MSYS*|CYGWIN*) os=windows ;;
    *) echo "clippy-ratchet: unknown host $(uname -s); pass --os" >&2; exit 2 ;;
  esac
fi
case "$os" in linux|macos|windows) ;; *) echo "clippy-ratchet: --os must be linux, macos or windows (got '$os')" >&2; exit 2 ;; esac
base=scripts/ci/clippy-baseline-$os.toml
command -v jq >/dev/null || { echo "clippy-ratchet: jq is required" >&2; exit 2; }
tmp=$(mktemp "${TMPDIR:-/tmp}/clippy-ratchet.XXXXXX"); trap 'rm -f "$tmp" "$tmp.cur" "$base.new"' EXIT
if [ -n "$from" ]; then cp "$from" "$tmp"; else
  cargo clippy --all-targets --keep-going --message-format=json -- -D warnings >"$tmp" 2>/dev/null || true
fi
[ -s "$tmp" ] || { echo "clippy-ratchet: no clippy output" >&2; exit 2; }
# tr: jq on Windows ends its lines with CRLF, which would end up inside the lint names
jq -r 'select(.reason=="compiler-message")|.message|select(.level=="error" and .code!=null)
       |(.spans|map(select(.is_primary))|.[0]) as $s|"\(.code.code)\t\($s.file_name):\($s.line_start):\($s.column_start)"' "$tmp" \
  | tr -d '\r' | sort -u | cut -f1 | sort | uniq -c | awk '{printf "%s %d\n", $2, $1}' >"$tmp.cur"
baseline_of() { awk -F' *= *' -v k="\"$1\"" '$1==k {print $2+0; found=1} END{if(!found) print 0}' "$base" 2>/dev/null || echo 0; }
echo "clippy-ratchet: measured on $os (lint count):"; sed 's/^/  /' "$tmp.cur"
fail=0
if [ "$mode" = check ]; then
  while read -r lint n; do
    b=$(baseline_of "$lint")
    if [ "$n" -gt "$b" ]; then echo "clippy-ratchet: $lint rose to $n (baseline $b in $base)" >&2; fail=1; fi
  done <"$tmp.cur"
  total=$(awk '{s+=$2} END{print s+0}' "$tmp.cur")
  [ $fail -eq 0 ] && echo "clippy-ratchet: ok on $os ($total diagnostics, none above $base)"
  exit $fail
fi
{
  echo "# Clippy diagnostics per lint (unique lint/file/line/column) on $os under: cargo clippy --all-targets -- -D warnings"
  echo "# Numbers only go down. Update with scripts/ci/clippy-ratchet.sh --update (shrink only)."
  while read -r lint n; do
    b=$(baseline_of "$lint")
    if [ "$mode" = update ] && [ "$n" -gt "$b" ]; then echo "clippy-ratchet: refusing to raise $lint from $b to $n" >&2; exit 1; fi
    echo "\"$lint\" = $n"
  done < <(sort "$tmp.cur")
} >"$base.new"
mv "$base.new" "$base"
echo "clippy-ratchet: wrote $base"
