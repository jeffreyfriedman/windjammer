#!/bin/sh
# Gate for where scripts/wj/ci.wj finds the private history-rewrite directory (selftest case rw1): only WJ_CI_REWRITE names it.
# A scratch checkout gets a planted internal-docs/history-rewrite BESIDE it whose scripts leave a mark when they run. With
# WJ_CI_REWRITE unset, the cases that need the real scripts (m12, m12b, m14, p1-p9) must SKIP, say why and never run the
# planted ones (a fresh clone has no sibling repos). A run where every case SKIPs has 0 PASS, so trunk's z1 rule makes ci.wj exit 1
# with "no case passed ... 0 PASS": the all-SKIP checks below assert that nonzero exit and message, never exit 0. With WJ_CI_REWRITE naming a directory that lacks a script, they SKIP and say so;
# with it naming one that has the script, that directory is used. A git-filter-repo stand-in on PATH gets every case past its own SKIP.
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
wj=${WJ:-wj}
# ci.wj imports the ecosystem packages (scripts/wj/wj.toml): without them `wj check` reports one WJ0044 per call and the interpreter refuses
# to run it. Find them the way scripts/wj/ci.sh does (WJ_ECOSYSTEM, a checkout-root sibling dir, or beside the git common dir), else fail by name.
if [ -z "${WJ_ECOSYSTEM:-}" ] && [ ! -d "$root/windjammer-ecosystem" ]; then
    common=$(git -C "$root" rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || common=
    [ -n "$common" ] && [ -d "$(dirname "$(dirname "$common")")/windjammer-ecosystem" ] && WJ_ECOSYSTEM=$(dirname "$(dirname "$common")")/windjammer-ecosystem && export WJ_ECOSYSTEM
fi
if [ -z "${WJ_ECOSYSTEM:-}" ] && [ ! -d "$root/windjammer-ecosystem" ]; then
    echo "FAIL no windjammer-ecosystem checkout: set WJ_ECOSYSTEM=<path> (scripts/wj/ci.wj depends on its packages)"; exit 2
fi
command -v "$wj" >/dev/null 2>&1 || { echo "FAIL no wj at '$wj' (set WJ=<path>)"; exit 2; }
d=$(mktemp -d "${TMPDIR:-/tmp}/ci-rewrite-dir.XXXXXX") || exit 2
trap 'rm -rf "$d"' EXIT
unset WJ_CI_REWRITE
# the scratch checkout: its own git repo (so its git common dir sits in $d) with the real tooling linked in
mkdir -p "$d/main" && git init -q "$d/main" && ln -s "$root/scripts" "$d/main/scripts" && ln -s "$root/.github" "$d/main/.github" || exit 2
git -C "$d/main" -c user.name=selftest -c user.email=selftest@example.invalid commit -q --allow-empty -m base || exit 2
plant() { # DIR MARK: stand-in history-rewrite scripts that write MARK when run
    mkdir -p "$1"
    for f in execute.sh selftest.sh; do
        printf '#!/bin/sh\necho used > %s\necho "ok: the keyword fast path (stand-in)"\necho "SELFTEST PASS"\nexit 0\n' "$2" > "$1/$f"
    done
    printf 'marker-one\nmarker-two\n' > "$1/selftest-markers.txt"
}
plant "$d/internal-docs/history-rewrite" "$d/sibling-used"
plant "$d/named" "$d/named-used"
mkdir -p "$d/empty" "$d/bin"
printf '#!/bin/sh\necho "git-filter-repo stand-in"\n' > "$d/bin/git-filter-repo" && chmod +x "$d/bin/git-filter-repo"
run_ci() { # CASE...: ci.wj selftest from the scratch checkout
    (cd "$d/main" && PATH="$d/bin:$PATH" WJ_CI_ROOT="$d/main" WJ_CI_HOME="$d/home" WJ_CI_SCRATCH="$d/scratch" \
        "$wj" run --interpret "$root/scripts/wj/ci.wj" selftest "$@" 2>&1)
}
fail=0
check() { # label condition_rc output
    if [ "$2" = 0 ]; then echo "PASS $1"; else echo "FAIL $1"; printf '%s\n' "$3" | tail -15 | sed 's/^/    /'; fail=1; fi
}
o=$(run_ci m12 m12b m14 p1 p5); rc=$?
miss=0
for c in m12 m12b m14 p1 p5; do printf '%s\n' "$o" | grep -q "^SKIP $c  WJ_CI_REWRITE is not set" || miss=1; done
check "WJ_CI_REWRITE unset: m12, m12b, m14, p1, p5 SKIP and say WJ_CI_REWRITE is not set; the all-SKIP run exits 1 with the 0 PASS line (exit $rc)" "$([ "$rc" = 1 ] && printf '%s\n' "$o" | grep -q "0 PASS" && [ "$miss" = 0 ] && echo 0 || echo 1)" "$o"
check "WJ_CI_REWRITE unset: the history-rewrite directory beside the checkout is never run" "$([ ! -e "$d/sibling-used" ] && echo 0 || echo 1)" "$o"
o=$(WJ_CI_REWRITE="$d/empty" run_ci m12 p1 p5); rc=$?
miss=0
for c in m12 p1; do printf '%s\n' "$o" | grep -q "^SKIP $c  no execute.sh in WJ_CI_REWRITE" || miss=1; done
printf '%s\n' "$o" | grep -q "^SKIP p5  no selftest.sh in WJ_CI_REWRITE" || miss=1
check "WJ_CI_REWRITE without the scripts: m12, p1, p5 SKIP and name the missing file; the all-SKIP run exits 1 with the 0 PASS line (exit $rc)" "$([ "$rc" = 1 ] && printf '%s\n' "$o" | grep -q "0 PASS" && [ "$miss" = 0 ] && echo 0 || echo 1)" "$o"
o=$(WJ_CI_REWRITE="$d/named" run_ci p5); rc=$?
check "WJ_CI_REWRITE with selftest.sh: p5 runs that directory's script and passes (exit $rc)" "$([ "$rc" = 0 ] && [ -e "$d/named-used" ] && echo 0 || echo 1)" "$o"
check "... and still never the one beside the checkout" "$([ ! -e "$d/sibling-used" ] && echo 0 || echo 1)" "$o"
exit $fail
