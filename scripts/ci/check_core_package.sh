#!/usr/bin/env bash
# The check publish.yml runs before scripts/ci/publish_crates.sh publishes the crates with `--allow-dirty`.
#
# The agent index is build output and gitignored, so cargo's own VCS check would refuse it; the core is published with
# --allow-dirty, which turns that check off for every file. This script puts back an exact one, fail-closed:
#   1. the tracked files match the commit: `git status --porcelain` is empty (modified, deleted, renamed and untracked
#      non-ignored files);
#   2. every path in `cargo package --list` is tracked (`git ls-files`), or is one of the 9 built index files, or is a staged
#      runtime source, or is a file cargo writes itself (Cargo.toml.orig, .cargo_vcs_info.json). Any other gitignored file
#      under an `include` glob is refused. The runtime sources are staged here and compared with the tracked ones
#      (scripts/ci/stage_runtime_source.sh);
#   3. the package has all 9 index files, Cargo.toml.orig, agent_index/builtins.txt and the `wj docs` sources the build embeds.
# Any command that fails fails the check. Run it from the checkout root after `wj agent-index -o agent_index`.
#
#   scripts/ci/check_core_package.sh             check the checkout in the current directory
#   scripts/ci/check_core_package.sh --selftest  planted cases in a scratch repo with a stand-in cargo; needs only bash and git
# CARGO names the cargo to run (default: cargo).
set -euo pipefail

# The built index files; .gitignore lists the same 9 (builtins.txt is hand-written and tracked).
INDEX_FILES=(errors.json effects_taint.json stdlib.json spec.json changelog.json lint_policy.json docs_index.json
    index_meta.json verified_manifest.json)
# Files cargo writes into the package itself. .cargo_vcs_info.json is allowed but not required: a cargo that packages a
# dirty tree may leave it out, and cargo writes its contents, not the checkout.
CARGO_REQUIRED=(Cargo.toml.orig)
CARGO_ALLOWED=(.cargo_vcs_info.json)
# Required tracked entries and path prefixes (the `wj docs` index sources build.rs embeds).
REQUIRED_TRACKED=(Cargo.toml agent_index/builtins.txt)
REQUIRED_PREFIXES=(docs/agent/ examples/verified/)

STAGE_SCRIPT=$(cd "$(dirname "$0")" && pwd)/stage_runtime_source.sh

die() { echo "ERROR: $*" >&2; exit 1; }

check() {
    local cargo=${CARGO:-cargo} status packaged tracked staged allowed extra missing f p
    work=$(mktemp -d "${TMPDIR:-/tmp}/core-package-check.XXXXXX") || die "mktemp failed"
    trap 'rm -rf "$work"; bash "$STAGE_SCRIPT" clean' EXIT

    status=$(git status --porcelain --untracked-files=all) || die "git status failed"
    if [ -n "$status" ]; then
        printf '%s\n' "$status" >&2
        die "the checkout differs from the commit (only the gitignored agent index may be added)"
    fi

    bash "$STAGE_SCRIPT" stage || die "staging the runtime sources failed"
    CARGO="$cargo" bash "$STAGE_SCRIPT" check || die "the staged runtime sources are wrong"
    staged=$(find runtime_source -type f) || die "find failed"

    packaged=$("$cargo" package --list --allow-dirty) || die "cargo package --list failed"
    [ -n "$packaged" ] || die "cargo package --list printed nothing"
    printf '%s\n' "$packaged" | LC_ALL=C sort -u > "$work/packaged" || die "sort failed"

    tracked=$(git -c core.quotePath=false ls-files) || die "git ls-files failed"
    [ -n "$tracked" ] || die "git ls-files printed nothing"
    {
        printf '%s\n' "$tracked" "$staged"
        printf 'agent_index/%s\n' "${INDEX_FILES[@]}"
        printf '%s\n' "${CARGO_REQUIRED[@]}" "${CARGO_ALLOWED[@]}"
    } | LC_ALL=C sort -u > "$work/allowed" || die "sort failed"

    extra=$(LC_ALL=C comm -23 "$work/packaged" "$work/allowed") || die "comm failed"
    missing=""
    for f in "${INDEX_FILES[@]/#/agent_index/}" "${CARGO_REQUIRED[@]}" "${REQUIRED_TRACKED[@]}"; do
        grep -qxF -- "$f" "$work/packaged" || missing+="$f"$'\n'
    done
    for p in "${REQUIRED_PREFIXES[@]}"; do
        grep -q -- "^$p" "$work/packaged" || missing+="$p (no file under it)"$'\n'
    done

    if [ -n "$extra" ]; then
        printf '%s\n' "$extra" | sed 's/^/  /' >&2
        echo "ERROR: the package has files that are neither tracked nor in the allow-set (gitignored or stray build output)" >&2
    fi
    if [ -n "$missing" ]; then
        printf '  %s' "$missing" | sed '/^  $/d' >&2
        echo "ERROR: the package lacks required files (did \`wj agent-index -o agent_index\` run?)" >&2
    fi
    [ -z "$extra$missing" ] || exit 1
    echo "core package check: $(wc -l < "$work/packaged" | tr -d ' ') files, all tracked or in the allow-set"
}

# --- self-test: each planted case runs this script in a scratch repo; the clean case must pass and every other must fail.
selftest() {
    local self failures=0
    self=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
    d=$(mktemp -d "${TMPDIR:-/tmp}/core-package-selftest.XXXXXX") || die "mktemp failed"
    trap 'rm -rf "$d"' EXIT
    # keep the scratch repos off the caller's git configuration
    export HOME="$d/home" XDG_CONFIG_HOME="$d/xdg" GIT_CONFIG_NOSYSTEM=1
    mkdir -p "$HOME" "$XDG_CONFIG_HOME"
    # A stand-in cargo: lists what the core's `include` globs match on disk (cargo does not read .gitignore for them), plus
    # the files cargo writes. FAKE_CARGO_FAIL makes it print part of the list and exit 101; FAKE_CARGO_EXTRA adds a path.
    mkdir -p "$d/bin"
    cat > "$d/bin/cargo" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[ "$*" = "package --list --allow-dirty" ] || { echo "stand-in cargo: unexpected args: $*" >&2; exit 2; }
find src std agent_index docs/agent examples/verified runtime_source -type f 2>/dev/null | LC_ALL=C sort
echo Cargo.toml
[ -z "${FAKE_CARGO_FAIL:-}" ] || { echo "error: failed to prepare local package" >&2; exit 101; }
printf '%s\n' Cargo.toml.orig .cargo_vcs_info.json
[ -z "${FAKE_CARGO_EXTRA:-}" ] || echo "$FAKE_CARGO_EXTRA"
EOF
    chmod +x "$d/bin/cargo"

    fresh() { # a committed checkout with the 9 index files built
        rm -rf "$d/repo" && mkdir -p "$d/repo" && cd "$d/repo"
        git init -q . && git config user.name selftest && git config user.email selftest@example.invalid
        mkdir -p src std agent_index docs/agent examples/verified crates/windjammer-runtime/{src,shared/src}
        for f in {,shared/}Cargo.toml {,shared/}src/lib.rs; do echo "# $f" > "crates/windjammer-runtime/$f"; done
        echo 'fn main() {}' > src/main.rs && echo 'x' > std/core.wj && echo 'print' > agent_index/builtins.txt
        echo '# doc' > docs/agent/a.md && echo 'fn main() {}' > examples/verified/v.wj && echo '[package]' > Cargo.toml
        printf '/agent_index/%s\n' "${INDEX_FILES[@]}" > .gitignore
        printf '*.tmp-gen\n.DS_Store\n/runtime_source/\n' >> .gitignore
        git add -A && git commit -q -m base
        for f in "${INDEX_FILES[@]}"; do echo '{}' > "agent_index/$f"; done
    }
    run_case() { # NAME WANT(pass|fail) WHY [ENV=V...]: run the check in $d/repo; a fail must print WHY (the reason it is wanted)
        local name=$1 want=$2 why=$3 got out; shift 3
        out=$(cd "$d/repo" && env CARGO="$d/bin/cargo" "$@" bash "$self" 2>&1) && got=pass || got=fail
        if [ "$got" = "$want" ] && { [ -z "$why" ] || printf '%s\n' "$out" | grep -qF -- "$why"; }; then
            echo "ok   $name: $got${why:+ (\"$why\")}"
        else
            echo "FAIL $name: $got, expected $want${why:+ with \"$why\"}"; printf '%s\n' "$out" | sed 's/^/     /'
            failures=$((failures + 1))
        fi
    }

    local extra="neither tracked nor in the allow-set" lacks="the package lacks required files"
    fresh; run_case "clean checkout with the built index" pass "all tracked or in the allow-set"
    fresh; touch src/scratch.tmp-gen; run_case "ignored file under an include glob (src/scratch.tmp-gen)" fail "$extra"
    fresh; touch std/.DS_Store; run_case "ignored file under an include glob (std/.DS_Store)" fail "$extra"
    fresh; rm agent_index/changelog.json; run_case "missing index file (agent_index/changelog.json)" fail "$lacks"
    fresh; rm agent_index/lint_policy.json agent_index/effects_taint.json
    run_case "missing index files (lint_policy.json, effects_taint.json)" fail "$lacks"
    fresh; run_case "failing cargo package --list (partial output, exit 101)" fail "cargo package --list failed" FAKE_CARGO_FAIL=1
    fresh; run_case "failing git (no repository)" fail "git status failed" GIT_DIR="$d/no-such-repo"
    fresh; touch crates/windjammer-runtime/src/scratch.tmp-gen
    run_case "ignored file in the runtime sources that wj embeds" fail "runtime_source/src/scratch.tmp-gen is no copy of a tracked file"
    fresh; rm -r crates/windjammer-runtime/shared && git commit -qam drop
    run_case "no crate shared by the compiler and the runtime" fail "staging the runtime sources failed"
    fresh; run_case "cargo not found" fail "cargo package --list failed" CARGO="$d/bin/no-such-cargo"
    fresh; run_case "unexpected extra package entry (build/out.rs)" fail "$extra" FAKE_CARGO_EXTRA=build/out.rs
    fresh; echo '{}' > agent_index/notes.json; run_case "untracked stray file in agent_index/" fail "differs from the commit"
    fresh; echo 'changed' >> src/main.rs; run_case "modified tracked file" fail "differs from the commit"
    fresh; git rm -q --cached docs/agent/a.md && rm docs/agent/a.md && git commit -q -m drop
    run_case "no wj docs sources under docs/agent/" fail "docs/agent/ (no file under it)"

    if [ "$failures" -ne 0 ]; then
        echo "check_core_package selftest: $failures case(s) wrong"; exit 1
    fi
    echo "check_core_package selftest: all cases right"
}

case "${1:-}" in
    "") check ;;
    --selftest) selftest ;;
    *) die "usage: $0 [--selftest]" ;;
esac
