#!/usr/bin/env bash
# scripts/ci/changes.sh — decide whether a change needs the heavy CI jobs.
#
#   changes.sh            read changed paths (one per line) on stdin, print `code=true` or `code=false`
#   changes.sh BASE HEAD  list the paths with `git diff --name-only BASE...HEAD`, then decide
#
# `code=false` only when the change set is non-empty and EVERY path matches the inert list below.
# Anything else, an empty list or a git failure prints `code=true` (fail open: run the tests).
#
# The inert list holds only paths that nothing builds, embeds (include_str!, build.rs, Cargo.toml `include`)
# or reads in a test, and whose own gates still run:
#   docs/book/src/**/*.md   book prose: the Book workflow runs its gates on every PR that touches docs/book/**,
#                           and Docs Truth (always runs) checks links and promises
#   .github/ISSUE_TEMPLATE/**, .github/PULL_REQUEST_TEMPLATE.md   GitHub-only templates
#   CODE_OF_CONDUCT.md, SECURITY.md, PROFILING.md, INTEGRATION_NOTES.md   governance and notes no code reads
# Deliberately NOT inert: docs/agent/*.md (embedded in wj), docs/**/*.toml and *.json (allowlists, ratchets),
# docs/*.css and docs/**/*.wj (include_str!), templates/** (embedded), README.md, CHANGELOG.md, LICENSE-*
# (Cargo.toml include), and every other markdown file.
# Adding a pattern needs a grep proving nothing reads the path, and a case in scripts/ci/changes_test.sh.
set -u

inert() {
  case "$1" in
    docs/book/src/*.md) return 0 ;;
    .github/ISSUE_TEMPLATE/*) return 0 ;;
    .github/PULL_REQUEST_TEMPLATE.md) return 0 ;;
    CODE_OF_CONDUCT.md | SECURITY.md | PROFILING.md | INTEGRATION_NOTES.md) return 0 ;;
  esac
  return 1
}

decide() {
  local n=0 path
  while IFS= read -r path; do
    [ -z "$path" ] && continue
    n=$((n + 1))
    if ! inert "$path"; then
      echo "code=true"
      return
    fi
  done
  if [ "$n" -eq 0 ]; then echo "code=true"; else echo "code=false"; fi
}

if [ "$#" -eq 2 ]; then
  if ! list=$(git diff --name-only "$1...$2"); then
    echo "code=true"
    exit 0
  fi
  printf '%s\n' "$list" | decide
else
  decide
fi
