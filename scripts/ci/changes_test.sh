#!/usr/bin/env bash
# scripts/ci/changes_test.sh — must-fail check for scripts/ci/changes.sh. Run by the `changes` job before it decides.
# Each case pairs a change set with the expected output; a wrong answer (in particular `code=false` for a path the
# build or a test reads) fails the job, and with it every PR.
set -u
here=$(cd "$(dirname "$0")" && pwd)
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
# Fail open: empty change set.
got=$("$here/changes.sh" </dev/null)
[ "$got" = code=true ] || { echo "FAIL: empty change set gave $got" >&2; fail=1; }
# One code path among inert ones is enough.
expect code=true docs/book/src/why.md src/lib.rs
expect code=true SECURITY.md docs/agent/x.md
# Inert paths alone skip the heavy jobs.
expect code=false docs/book/src/why.md
expect code=false docs/book/src/tutorial/ch1.md docs/book/src/SUMMARY.md
expect code=false SECURITY.md CODE_OF_CONDUCT.md
expect code=false .github/ISSUE_TEMPLATE/bug.md .github/PULL_REQUEST_TEMPLATE.md
# Git failure (unknown revisions) fails open.
got=$("$here/changes.sh" no-such-rev-a no-such-rev-b 2>/dev/null)
[ "$got" = code=true ] || { echo "FAIL: git failure gave $got" >&2; fail=1; }
[ "$fail" -eq 0 ] && echo "changes_test: ok"
exit "$fail"
