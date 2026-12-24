#!/usr/bin/env bash
# scripts/ci/changes_test.sh — must-fail check for scripts/ci/changes.sh. Run by the `changes` job before it decides.
# Each case pairs a change set with the expected output; a wrong answer (in particular `code=false` for a path the
# build or a test reads) fails the job, and with it every PR.
set -u
here=$(cd "$(dirname "$0")" && pwd)
cd "$here/../.." || exit 1
fail=0
expect() {
  local want=$1 got
  shift
  got=$(printf '%s\n' "$@" | "$here/changes.sh")
  if [ "$got" != "$want" ]; then
    echo "FAIL: expected $want, got $got, for: $*" >&2
    fail=1
  fi
}
# Paths the build or a test reads must run the tests.
expect code=true docs/agent/x.md
expect code=true docs/agent/index.md
expect code=true docs/foo.toml
expect code=true docs/MODULE_MAP.toml
expect code=true docs/architecture-allowlist.toml
expect code=true docs/generated/measured.json
expect code=true docs/error_catalog_style.css
expect code=true docs/drift/pilot6-repros/a.wj
expect code=true docs/reference/errors.md
expect code=true docs/book/features.toml
expect code=true docs/book/src/tutorial/sample.wj
expect code=true templates/web/README.md
expect code=true README.md
expect code=true CHANGELOG.md
expect code=true LICENSE-MIT
expect code=true src/lib.rs
expect code=true Cargo.lock
expect code=true .github/workflows/test.yml
expect code=true scripts/ci/changes.sh
# Book pages that a test reads by path (interpreter_one_thread_tasks_test.rs) are code.
expect code=true docs/book/src/tutorial/async.md
expect code=true docs/book/src/tutorial/concurrency.md
expect code=true docs/book/src/showcase/side-by-side.md
# Derived check: every page under docs/book/src whose path a test or source names must give code=true.
for page in $(git ls-files docs/book/src | grep '\.md$'); do
  rel=${page#docs/book/src/}
  if git grep -qF -e "$rel" -- tests src crates tools build.rs build_support scripts/book; then
    expect code=true "$page"
  fi
done
# Renames: moving code into an inert path lists the old path too and must run the tests.
tmp=$(mktemp -d "${TMPDIR:-/tmp}/changes-test.XXXXXX") || exit 1
git init -q "$tmp/r" && cd "$tmp/r" || exit 1
git config user.email t@example.invalid && git config user.name t
mkdir -p docs/book/src && echo 'fn main() {}' > build.rs && git add -A && git commit -qm a
git mv build.rs docs/book/src/zz.md && git commit -qm b
got=$("$here/changes.sh" HEAD~1 HEAD)
[ "$got" = code=true ] || { echo "FAIL: rename of build.rs into the book gave $got" >&2; fail=1; }
cd "$here/../.." && rm -rf "$tmp"
# Fail closed (run the tests): empty change set.
got=$("$here/changes.sh" </dev/null)
[ "$got" = code=true ] || { echo "FAIL: empty change set gave $got" >&2; fail=1; }
# One code path among inert ones is enough.
expect code=true docs/book/src/why.md src/lib.rs
expect code=true SECURITY.md docs/agent/x.md
# Inert paths alone skip the heavy jobs.
expect code=false docs/book/src/zz-unreferenced-page.md
expect code=false docs/book/src/tutorial/zz-unreferenced.md docs/book/src/zz-other-page.md
expect code=false SECURITY.md CODE_OF_CONDUCT.md
expect code=false .github/ISSUE_TEMPLATE/bug.md .github/PULL_REQUEST_TEMPLATE.md
# Git failure (unknown revisions) fails closed: run the tests.
got=$("$here/changes.sh" no-such-rev-a no-such-rev-b 2>/dev/null)
[ "$got" = code=true ] || { echo "FAIL: git failure gave $got" >&2; fail=1; }
# A git grep error in the book-page check (here: no repository) fails closed: the page counts as read.
got=$(printf '%s\n' docs/book/src/zz-unreferenced-page.md | GIT_DIR=/nonexistent/changes-test "$here/changes.sh" 2>/dev/null)
[ "$got" = code=true ] || { echo "FAIL: git grep error gave $got for an unreferenced book page" >&2; fail=1; }
# Workflow lint: every job that needs `changes` must fail closed. `== 'true'` skips the job when the changes job
# fails or is canceled (empty output), and without a status function a job whose needs failed is skipped anyway.
gate="if: \${{ !cancelled() && needs.changes.outputs.code != 'false' }}"
for wf in .github/workflows/*.yml .github/workflows/*.yaml; do
  [ -f "$wf" ] || continue
  if grep -nE "outputs\.code *== *'true'" "$wf" >&2; then
    echo "FAIL: $wf gates on outputs.code == 'true'; use: $gate" >&2
    fail=1
  fi
  bad=$(awk -v gate="$gate" '
    function check() { if (job != "" && needs && !gated) print job }
    /^jobs:/ { injobs = 1; next }
    injobs && /^[^ #]/ { check(); injobs = 0; job = "" }
    injobs && /^  [A-Za-z0-9_-]+:/ { check(); job = $1; needs = 0; gated = 0; next }
    injobs && /^    needs:/ && /(^|[^A-Za-z0-9_-])changes([^A-Za-z0-9_-]|$)/ { needs = 1 }
    injobs && /^    if:/ { line = $0; sub(/^ +/, "", line); sub(/ +$/, "", line); if (line == gate) gated = 1 }
    END { check() }
  ' "$wf")
  if [ -n "$bad" ]; then
    echo "FAIL: $wf: jobs that need changes without the fail-closed gate ($gate): $bad" >&2
    fail=1
  fi
done
[ "$fail" -eq 0 ] && echo "changes_test: ok"
exit "$fail"
