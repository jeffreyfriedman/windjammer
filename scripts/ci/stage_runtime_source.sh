#!/usr/bin/env bash
# Puts the sources of windjammer-runtime, which `wj` embeds, where the `windjammer` package can carry them.
#
# Cargo never packs a directory that is a package of its own, so crates/windjammer-runtime and the windjammer-shared inside
# it are not in the published package. `stage` copies what the build embeds to runtime_source/ (gitignored), each
# Cargo.toml as Cargo.toml.staged. build.rs reads that copy only where the crate itself is missing (`on_disk` in
# build_support/content_key.rs): a checkout never builds from it. The publish scripts stage, check and clean up by themselves.
#
#   scripts/ci/stage_runtime_source.sh stage       write runtime_source/ from the checkout in the current directory
#   scripts/ci/stage_runtime_source.sh check       the copy has every tracked file, byte for byte, and nothing else, and
#                                                  `cargo package --list` has every file of the copy
#   scripts/ci/stage_runtime_source.sh clean       remove runtime_source/
#   scripts/ci/stage_runtime_source.sh --selftest  planted cases in a scratch repo with a stand-in cargo; needs only bash and git
# CARGO names the cargo to run (default: cargo).
set -euo pipefail

CRATE=crates/windjammer-runtime
STAGED=runtime_source
# What build.rs embeds: the entry of the runtime crate in build_support/watched.rs.
PARTS=(Cargo.toml src shared/Cargo.toml shared/src)

die() { echo "stage_runtime_source: $*" >&2; exit 1; }

stage() {
    local part to
    rm -rf "$STAGED"
    for part in "${PARTS[@]}"; do
        to=$STAGED/$part
        mkdir -p "$(dirname "$to")"
        cp -R "$CRATE/$part" "$to" || die "cannot copy $CRATE/$part"
    done
    find "$STAGED" -name Cargo.toml -type f | while read -r to; do mv "$to" "$to.staged"; done
}

check() {
    local tracked file copy packaged problems=''
    tracked=$(git -c core.quotePath=false ls-files -- "${PARTS[@]/#/$CRATE/}") || die "git ls-files failed"
    [ -n "$tracked" ] || die "git tracks no file of $CRATE"
    [ -d "$STAGED" ] || die "$STAGED/ is missing: run '$0 stage' first"
    packaged=$("${CARGO:-cargo}" package --list --allow-dirty) || die "cargo package --list failed"
    copies=''
    while read -r file; do
        copy=$STAGED/${file#"$CRATE"/}
        case $copy in */Cargo.toml) copy+=.staged ;; esac
        copies+=$copy$'\n'
        cmp -s "$file" "$copy" || problems+="  $copy is missing or differs from $file"$'\n'
        grep -qxF -- "$copy" <<<"$packaged" || problems+="  $copy is not in the package (Cargo.toml, include)"$'\n'
    done <<<"$tracked"
    while read -r file; do
        grep -qxF -- "$file" <<<"$copies" || problems+="  $file is no copy of a tracked file"$'\n'
    done < <(find "$STAGED" -type f)
    [ -z "$problems" ] || die "the staged runtime sources are not the tracked ones:"$'\n'"$problems"
    echo "stage_runtime_source: $(grep -c . <<<"$tracked") files, byte for byte, all in the package"
}

selftest() {
    local self failures=0
    self=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
    d=$(mktemp -d "${TMPDIR:-/tmp}/stage-runtime-selftest.XXXXXX") || die "mktemp failed"
    trap 'rm -rf "$d"' EXIT
    export HOME="$d/home" XDG_CONFIG_HOME="$d/xdg" GIT_CONFIG_NOSYSTEM=1
    mkdir -p "$HOME" "$XDG_CONFIG_HOME" "$d/bin"
    # Lists what `include` matches on disk; DROPS is a path the include globs do not match.
    cat > "$d/bin/cargo" <<'EOS'
#!/usr/bin/env bash
[ "$*" = "package --list --allow-dirty" ] || { echo "stand-in cargo: unexpected args: $*" >&2; exit 2; }
echo Cargo.toml; [ -z "${CARGO_FAILS:-}" ] || exit 101
find runtime_source -type f | grep -vxF -- "${DROPS:-none}"
EOS
    chmod +x "$d/bin/cargo"
    script() { (cd "$d/repo" && env CARGO="$d/bin/cargo" "${ENV[@]}" bash "$self" "$1" 2>&1); }
    fresh() { # a committed checkout with the sources staged
        ENV=(X=x)
        rm -rf "$d/repo" && mkdir -p "$d/repo/$CRATE/src/platform" "$d/repo/$CRATE/shared/src/caps_core" "$d/repo/$CRATE/tests"
        (cd "$d/repo/$CRATE" && echo '[package]' > Cargo.toml && echo 'mod fs;' > src/lib.rs && echo 'fn f() {}' > src/platform/fs.rs &&
            echo '[package] # shared' > shared/Cargo.toml && echo 'pub mod caps_core;' > shared/src/lib.rs &&
            echo 'table' > shared/src/caps_core/fold.txt && echo '# not embedded' > README.md && echo 'fn t() {}' > tests/t.rs)
        (cd "$d/repo" && echo "/$STAGED/" > .gitignore && git init -q . && git add -A &&
            git -c user.name=selftest -c user.email=selftest@example.invalid commit -q -m base)
        script stage || { echo "FAIL stage"; exit 1; }
    }
    expect() { # NAME WANT(pass|fail) WHY: check must pass or fail and say WHY
        local out got=pass
        out=$(script check) || got=fail
        if [ "$got" = "$2" ] && grep -qF -- "$3" <<<"$out"; then echo "ok   $1"; else
            echo "FAIL $1: $got, want $2 with \"$3\""; printf '%s\n' "$out" | sed 's/^/     | /'; failures=$((failures + 1))
        fi
    }
    fresh; expect "a fresh copy" pass "6 files, byte for byte"
    fresh; echo '// edited' >> "$d/repo/$CRATE/src/lib.rs"; expect "a source edited after staging" fail "runtime_source/src/lib.rs is missing or differs"
    fresh; rm "$d/repo/$STAGED/src/platform/fs.rs"; expect "a staged file dropped" fail "runtime_source/src/platform/fs.rs is missing"
    fresh; rm "$d/repo/$STAGED/shared/Cargo.toml.staged"; expect "a staged manifest dropped" fail "shared/Cargo.toml.staged is missing"
    fresh; echo x >> "$d/repo/$STAGED/shared/src/caps_core/fold.txt"; expect "a staged file changed" fail "fold.txt is missing or differs"
    fresh; echo x > "$d/repo/$STAGED/src/extra.rs"; expect "a stray staged file" fail "extra.rs is no copy of a tracked file"
    fresh; echo x > "$d/repo/$CRATE/src/new.rs"; script stage; expect "an untracked source staged" fail "new.rs is no copy of a tracked file"
    fresh; ENV=(DROPS=runtime_source/shared/src/lib.rs); expect "a file the package leaves out" fail "shared/src/lib.rs is not in the package"
    fresh; ENV=(CARGO_FAILS=1); expect "a failing cargo package --list" fail "cargo package --list failed"
    fresh; script clean; expect "nothing staged" fail "is missing: run"
    if [ "$failures" -ne 0 ]; then echo "stage_runtime_source selftest: $failures case(s) wrong"; exit 1; fi
    echo "stage_runtime_source selftest: all cases right"
}

case "$*" in
    stage) stage ;;
    check) check ;;
    clean) rm -rf "$STAGED" ;;
    --selftest) selftest ;;
    *) die "usage: $0 stage | check | clean | --selftest" ;;
esac
