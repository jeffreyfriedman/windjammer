#!/usr/bin/env bash
# scripts/ci/changes.sh — decide whether a change needs the heavy CI jobs.
#
#   changes.sh            read changed paths (one per line) on stdin, print `code=true` or `code=false`
#   changes.sh BASE HEAD  list the paths with `git diff --name-only BASE...HEAD` (a rename lists both
#                         the old and the new path, so moving code into an inert path still counts as code), then decide
#
# `code=false` only when the change set is non-empty and EVERY path matches the inert list below.
# Anything else, an empty list or a git failure prints `code=true` (fail closed: when unsure, run the tests).
# The workflows gate each heavy job on `code != 'false'` with `!cancelled()`, so a failed or canceled
# `changes` job (empty output) also runs everything; scripts/ci/changes_test.sh lints that shape.
# Known limit: a test that builds a page path from parts (for example format!("{dir}/{name}.md")) is not seen
# by the git grep below; name pages by their full path under docs/book/src in tests.
#
# The inert list holds only paths that nothing builds, embeds (include_str!, build.rs, Cargo.toml `include`)
# or reads in a test, and whose own gates still run:
#   docs/book/src/**/*.md   book prose that no test or source names (see book_page_unread): the Book workflow runs its gates on every PR that touches docs/book/**,
#                           and Docs Truth (always runs) checks links and promises
#   .github/ISSUE_TEMPLATE/**, .github/PULL_REQUEST_TEMPLATE.md   GitHub-only templates
#   CODE_OF_CONDUCT.md, SECURITY.md, PROFILING.md, INTEGRATION_NOTES.md   governance and notes no code reads
# Deliberately NOT inert: docs/agent/*.md (embedded in wj), docs/**/*.toml and *.json (allowlists, ratchets),
# docs/*.css and docs/**/*.wj (include_str!), templates/** (embedded), README.md, CHANGELOG.md, LICENSE-*
# (Cargo.toml include), and every other markdown file.
# Adding a pattern needs a grep proving nothing reads the path, and a case in scripts/ci/changes_test.sh.
set -u

# A book page is inert only if no test or source file names it: tests read pages by path (some by line number),
# for example tests/interpreter_one_thread_tasks_test.rs joins "docs/book/src" with "tutorial/async.md".
# Derived, not listed: a page whose path under docs/book/src appears anywhere in the code trees is treated as code,
# so a newly referenced page cannot slip through. Run from the repository root.
book_page_unread() {
  local rel=${1#docs/book/src/} rc
  git grep -qF -e "$rel" -- tests src crates tools build.rs build_support scripts/book 2>/dev/null
  rc=$?
  # git grep exits 0 on a match and 1 on no match; anything else (not a repository, bad pathspec, I/O error)
  # means we could not tell, so the page counts as read and the heavy jobs run (fail closed).
  [ "$rc" -eq 1 ]
}

inert() {
  case "$1" in
    docs/book/src/*.md) book_page_unread "$1"; return ;;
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
  if ! list=$(git diff --no-renames --name-only "$1...$2"); then
    echo "code=true"
    exit 0
  fi
  printf '%s\n' "$list" | decide
else
  decide
fi
