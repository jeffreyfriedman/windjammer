#!/bin/sh
# world.sh DIR [KNOWN_FAILURE_NAME]: a scratch world for `ci.sh selftest` (no network, nothing outside DIR):
#   DIR/src          a repo: next/v0.50.0 = C1, work = C2 (tests/, scripts/, .config/known-test-failures.txt)
#   DIR/rewrite      a stand-in for history-rewrite/ (fake execute.sh that "scrubs" by mirroring src, patterns file)
#   DIR/remote.git   an empty bare repo standing for the public remote
#   DIR/gh           a fake gh reading DIR/ghstate; DIR/fake/{cargo.sh,tests.txt} a fake cargo
set -eu
S=$1; known=${2:-}
here=$(cd "$(dirname "$0")" && pwd)
export GIT_AUTHOR_NAME=selftest GIT_AUTHOR_EMAIL=selftest@example.invalid GIT_COMMITTER_NAME=selftest GIT_COMMITTER_EMAIL=selftest@example.invalid
export GIT_AUTHOR_DATE="2026-01-01T00:00:00Z" GIT_COMMITTER_DATE="2026-01-01T00:00:00Z"
mkdir -p "$S/rewrite" "$S/fake" "$S/ghstate" "$S/home" "$S/scratch"
git init -q "$S/src"
git -C "$S/src" checkout -q -b next/v0.50.0
mkdir -p "$S/src/tests" "$S/src/src" "$S/src/.config"
printf 'fn one() {}\n' > "$S/src/src/lib.rs"
printf '#[test] fn x() {}\n' > "$S/src/tests/a_test.rs"
git -C "$S/src" add -A
git -C "$S/src" commit -q -m "base"
git -C "$S/src" checkout -q -b work
printf '#[test] fn y() {}\n' >> "$S/src/tests/a_test.rs"
printf '# known failures\n%s\n' "$known" > "$S/src/.config/known-test-failures.txt"
git -C "$S/src" add -A
git -C "$S/src" commit -q -m "add a test"
cp "$here/execute.sh" "$S/rewrite/execute.sh"
printf '# selftest patterns\nzz-forbidden-zz\ntext:(?<![a-z0-9])zzsecretzz(?![a-z0-9])\n' > "$S/rewrite/forbidden-patterns.txt"
git init -q --bare "$S/remote.git"
cp "$here/gh.sh" "$S/gh"
cp "$here/cargo.sh" "$S/fake/cargo.sh"
printf 'a_test::x\na_test::y\nb_test::z\nc_test::w\nd_test::q\ne_test::r\nf_test::s\ng_test::t\n' > "$S/fake/tests.txt"
