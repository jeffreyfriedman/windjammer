#!/usr/bin/env bash
# Publishes the crates of this workspace to crates.io, or dry-runs that. The one place that names the published crates.
#
# `cargo publish --workspace` packages every crate against the others through a local overlay, builds them all, and only then
# uploads them in dependency order, waiting for the index after each. So a new version needs no crate uploaded by hand first.
# It stops at a crate whose version is already on crates.io, so the versions that are there are left out: a release that
# stopped halfway is finished by running it again. Fail-closed: when the index cannot be read, nothing is uploaded.
#
#   scripts/ci/publish_crates.sh remaining      the crates whose version is not on crates.io yet, one per line
#   scripts/ci/publish_crates.sh dry-run        everything but the upload, for the crates `publish` would upload
#   scripts/ci/publish_crates.sh dry-run --all  the same for every crate, without asking crates.io what is there
#   scripts/ci/publish_crates.sh publish        upload them; needs CARGO_REGISTRY_TOKEN
#   scripts/ci/publish_crates.sh --selftest     planted cases with a stand-in cargo and index; needs only bash
#
# Before cargo starts, the runtime sources that `wj` embeds are staged for the core package and compared with the tracked
# ones (scripts/ci/stage_runtime_source.sh); the copy is removed at the end.
#
# --allow-dirty: the core's agent index and the staged sources are gitignored. scripts/ci/check_core_package.sh puts back an
# exact check and must run first (tests/mcp_guardrails_test.rs). CARGO, CURL and STAGE name the programs to run.
set -euo pipefail

PUBLISHED=(windjammer-shared wj-gpu-worker windjammer windjammer-runtime windjammer-lsp windjammer-mcp)
# Workspace members that are not published. A new member must be put in one of the two lists.
NOT_PUBLISHED=(wj_gpu)
INDEX=https://index.crates.io
STAGE=${STAGE:-$(cd "$(dirname "$0")" && pwd)/stage_runtime_source.sh}

die() { echo "publish_crates: $*" >&2; exit 1; }

# `name version` of every workspace member.
members() {
    local json found
    json=$("${CARGO:-cargo}" metadata --no-deps --format-version 1) || die "cargo metadata failed"
    found=$(printf '%s\n' "$json" | grep -oE '"name":"[^"]+","version":"[^"]+","id":"' |
        sed -E 's/"name":"([^"]+)","version":"([^"]+)".*/\1 \2/') || die "cargo metadata lists no package"
    printf '%s\n' "$found" | LC_ALL=C sort
}

# Every member is in exactly one list, and every listed crate is a member.
check_lists() { # MEMBERS
    local listed names
    listed=$(printf '%s\n' "${PUBLISHED[@]}" "${NOT_PUBLISHED[@]}" | LC_ALL=C sort)
    names=$(printf '%s\n' "$1" | cut -d' ' -f1)
    [ "$listed" = "$names" ] ||
        die "PUBLISHED and NOT_PUBLISHED must name each workspace member once; members: ${names//$'\n'/ }; listed: ${listed//$'\n'/ }"
}

# The path of a crate in the index: https://doc.rust-lang.org/cargo/reference/registry-index.html#index-files
index_path() {
    case ${#1} in
        1) echo "1/$1" ;;
        2) echo "2/$1" ;;
        3) echo "3/${1:0:1}/$1" ;;
        *) echo "${1:0:2}/${1:2:2}/$1" ;;
    esac
}

# Whether crates.io has NAME VERSION. The index is what cargo itself checks before an upload.
on_crates_io() {
    local name=$1 version=$2 reply code line
    reply=$("${CURL:-curl}" --silent --show-error --max-time 60 --retry 3 --header 'Cache-Control: no-cache' \
        --write-out '\n%{http_code}' "$INDEX/$(index_path "$name")") || die "cannot read the index entry of $name"
    code=${reply##*$'\n'}
    [ "$code" != 404 ] || return 1 # no version of this crate was ever published
    [ "$code" = 200 ] || die "the index answered $code for $name"
    reply=${reply%$'\n'*}
    case $reply in "{\"name\":\"$name\","*) ;; *) die "the index entry of $name is not one" ;; esac
    line=$(printf '%s\n' "$reply" | grep -F "\"vers\":\"$version\"") || return 1
    case $line in *'"yanked":true'*) die "$name $version is on crates.io and yanked; release a new version" ;; esac
}

remaining() { # MEMBERS
    local name version
    while read -r name version; do
        case " ${NOT_PUBLISHED[*]} " in *" $name "*) continue ;; esac
        if on_crates_io "$name" "$version"; then
            echo "$name $version is on crates.io already" >&2
        else
            echo "$name"
        fi
    done <<<"$1"
}

run() { # remaining|dry-run|publish [--all]
    local mode=$1 all todo name args
    all=$(members) || exit 1
    check_lists "$all"
    if [ "${2:-}" = --all ]; then todo=$(printf '%s\n' "${PUBLISHED[@]}"); else todo=$(remaining "$all") || exit 1; fi
    if [ "$mode" = remaining ]; then
        [ -z "$todo" ] || printf '%s\n' "$todo"
        return
    fi
    if [ -z "$todo" ]; then
        echo "publish_crates: every crate is on crates.io already, nothing to do"
        return
    fi
    args=(publish --workspace --allow-dirty)
    [ "$mode" = publish ] || args+=(--dry-run)
    while read -r name _; do
        grep -qxF -- "$name" <<<"$todo" || args+=(--exclude "$name")
    done <<<"$all"
    echo "publish_crates: $mode ${todo//$'\n'/ }"
    trap '"$STAGE" clean' EXIT
    "$STAGE" stage && "$STAGE" check || die "the runtime sources of the core package are wrong"
    "${CARGO:-cargo}" "${args[@]}"
}

# --- self-test: this script against a stand-in cargo and a stand-in index in a scratch directory.
selftest() {
    local self failures=0
    self=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
    d=$(mktemp -d "${TMPDIR:-/tmp}/publish-crates-selftest.XXXXXX") || die "mktemp failed"
    trap 'rm -rf "$d"' EXIT
    mkdir -p "$d/bin"
    # Serves $W/index/NAME, or a planted answer. Like curl: the body, then what --write-out asks for.
    cat > "$d/bin/curl" <<'EOS'
#!/usr/bin/env bash
name=${*: -1}; name=${name##*/}
[ -z "${CURL_FAILS:-}" ] || { echo "curl: (6) Could not resolve host" >&2; exit 6; }
[ -z "${CURL_CODE:-}" ] || { printf 'oops\n%s' "$CURL_CODE"; exit 0; }
if [ -f "$W/index/$name" ]; then cat "$W/index/$name"; printf '\n200'; else printf '<Error/>\n404'; fi
EOS
    # Like cargo: refuses to start when a version is in the index already; uploads in dependency order. UPLOADS=N stops
    # after N uploads, as a lost connection would.
    cat > "$d/bin/cargo" <<'EOS'
#!/usr/bin/env bash
set -euo pipefail
if [ "$1" = metadata ]; then
    printf '{"packages":['
    for m in ${MEMBERS:-windjammer windjammer-lsp windjammer-mcp windjammer-runtime windjammer-shared wj_gpu wj-gpu-worker}; do
        printf '{"name":"%s","version":"0.50.0","id":"path+file:///w#%s@0.50.0","dependencies":[{"name":"serde","source":null}]},' "$m" "$m"
    done
    printf '{}]}\n'; exit 0
fi
echo "$*" >> "$W/calls"
[ "$1 $2 $3" = "publish --workspace --allow-dirty" ] || { echo "stand-in cargo: unexpected: $*" >&2; exit 2; }
shift 3
dry='' excluded=' '
while [ $# -gt 0 ]; do
    case $1 in --dry-run) dry=1; shift ;; --exclude) excluded+="$2 "; shift 2 ;; *) echo "stand-in cargo: $1" >&2; exit 2 ;; esac
done
todo=()
for c in windjammer-shared wj-gpu-worker windjammer windjammer-lsp windjammer-mcp windjammer-runtime wj_gpu; do
    case $excluded in *" $c "*) ;; *) todo+=("$c") ;; esac
done
for c in "${todo[@]}"; do
    [ -n "$dry" ] || ! grep -qsF '"vers":"0.50.0"' "$W/index/$c" || { echo "error: crate $c@0.50.0 already exists on crates.io index" >&2; exit 101; }
done
[ -z "$dry" ] || exit 0
n=0
for c in "${todo[@]}"; do
    [ "$n" != "${UPLOADS:-}" ] || { echo "error: failed to publish $c" >&2; exit 101; }
    printf '{"name":"%s","vers":"0.50.0","deps":[],"yanked":false}\n' "$c" >> "$W/index/$c"
    echo "$c" >> "$W/uploads"; n=$((n + 1))
done
EOS
    # Notes each call next to cargo's. STAGE_FAILS is the command that fails.
    cat > "$d/bin/stage" <<'EOS'
#!/usr/bin/env bash
echo "$1" >> "$W/stage"; [ "$1" != "${STAGE_FAILS:-}" ] || { echo "stand-in stage: $1 failed" >&2; exit 1; }
[ "$1" != clean ] || grep -qs . "$W/calls" || echo "before cargo" >> "$W/stage"
EOS
    chmod +x "$d/bin/curl" "$d/bin/cargo" "$d/bin/stage"

    fresh() { rm -rf "$d/w"; mkdir -p "$d/w/index"; : > "$d/w/calls"; : > "$d/w/uploads"; : > "$d/w/stage"; }
    have() { # VERSION NAME...: crates.io has this version of each crate
        local v=$1 n; shift
        for n in "$@"; do printf '{"name":"%s","vers":"%s","deps":[{"name":"x","req":"^0.50.0"}],"yanked":false}\n' "$n" "$v" >> "$d/w/index/$n"; done
    }
    out=''
    script() { # [ENV=V...] -- ARGS: run this script against $d/w
        local envs=()
        while [ "$1" != -- ]; do envs+=("$1"); shift; done; shift
        out=$(env W="$d/w" CARGO="$d/bin/cargo" CURL="$d/bin/curl" STAGE="$d/bin/stage" ${envs[@]+"${envs[@]}"} bash "$self" "$@" 2>&1)
    }
    expect() { # NAME GOT WANT
        if [ "$2" = "$3" ]; then echo "ok   $1"; else
            echo "FAIL $1"; printf '     want: %s\n     got:  %s\n' "$3" "$2"; printf '%s\n' "$out" | sed 's/^/     | /'
            failures=$((failures + 1))
        fi
    }
    refused() { # NAME WHY [ENV=V...] -- ARGS: must fail, say WHY, and start no publish
        local name=$1 why=$2 got=ran; shift 2
        script "$@" || got=failed
        case $out in *"$why"*) ;; *) got="$got without saying \"$why\"" ;; esac
        [ ! -s "$d/w/calls" ] || got="$got after starting: $(cat "$d/w/calls")"
        expect "$name" "$got" failed
    }
    uploads() { tr '\n' ' ' < "$d/w/uploads"; }
    local all="windjammer-shared wj-gpu-worker windjammer windjammer-lsp windjammer-mcp windjammer-runtime "

    fresh; have 0.49.0 windjammer windjammer-runtime; have 0.50.0-rc.1 windjammer; have 10.50.0 windjammer-lsp
    script -- publish || true
    expect "a new version: every crate is uploaded, wj_gpu is not" "$(uploads)" "$all"

    fresh
    script UPLOADS=2 -- publish || true
    expect "a publish that stops after two crates" "$(uploads)" "windjammer-shared wj-gpu-worker "
    script -- remaining || true
    expect "  the other four remain" "$(printf '%s\n' "$out" | grep -v 'already' | tr '\n' ' ')" "windjammer windjammer-lsp windjammer-mcp windjammer-runtime "
    script -- publish || true
    expect "  the second run uploads them, and nothing twice" "$(uploads)" "$all"
    script -- publish && got=0 || got=$?
    expect "  a third run has nothing to do" "$got $(uploads)$(grep -c . "$d/w/calls")" "0 ${all}2"

    fresh; script -- dry-run --all || true
    expect "the runtime sources are staged and checked before cargo, and removed after it" "$(tr '\n' ' ' < "$d/w/stage")$(grep -c . "$d/w/calls")" "stage check clean 1"
    fresh; refused "the runtime sources cannot be staged" "runtime sources of the core package are wrong" STAGE_FAILS=stage -- publish
    fresh; refused "the staged runtime sources are not the tracked ones" "runtime sources of the core package are wrong" STAGE_FAILS=check -- dry-run --all
    fresh; script UPLOADS=0 -- publish && got=0 || got=$?
    expect "a failing cargo fails the script" "$got" 101
    fresh; have 0.50.0 wj-gpu-worker; script -- dry-run || true
    expect "a dry run leaves out what is there" "$(cat "$d/w/calls")" "publish --workspace --allow-dirty --dry-run --exclude wj-gpu-worker --exclude wj_gpu"
    fresh; have 0.50.0 wj-gpu-worker; script CURL_FAILS=1 -- dry-run --all || true
    expect "a dry run of all crates does not ask the index" "$(cat "$d/w/calls") $(uploads)" "publish --workspace --allow-dirty --dry-run --exclude wj_gpu "

    fresh; refused "no network" "cannot read the index entry" CURL_FAILS=1 -- publish
    fresh; refused "the index answers 503" "the index answered 503" CURL_CODE=503 -- publish
    fresh; refused "an answer that is no index entry" "is not one" CURL_CODE=200 -- publish
    fresh; have 0.50.0 windjammer; sed -i.bak 's/"yanked":false/"yanked":true/' "$d/w/index/windjammer"
    refused "a yanked version" "yanked" -- publish
    fresh; refused "a workspace member in neither list" "must name each workspace member once" \
        MEMBERS="windjammer windjammer-lsp windjammer-mcp windjammer-runtime windjammer-shared wj-new wj_gpu wj-gpu-worker" -- publish
    fresh; refused "a listed crate that is no member" "must name each workspace member once" \
        MEMBERS="windjammer windjammer-lsp windjammer-mcp windjammer-runtime wj_gpu wj-gpu-worker" -- publish
    fresh; refused "an unknown command" "usage" -- upload

    if [ "$failures" -ne 0 ]; then echo "publish_crates selftest: $failures case(s) wrong"; exit 1; fi
    echo "publish_crates selftest: all cases right"
}

case "$*" in
    remaining | dry-run | "dry-run --all" | publish) run "$@" ;;
    --selftest) selftest ;;
    *) die "usage: $0 remaining | dry-run [--all] | publish | --selftest" ;;
esac
