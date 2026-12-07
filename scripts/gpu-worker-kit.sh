#!/usr/bin/env bash
# The GPU worker's install kit (design interp-gpu-worker.md §6, phase P4). It builds and records; it never installs.
#
#   gpu-worker-kit.sh record [RECORD.md]   build `cargo build --release -p wj-gpu-worker --features wgpu`, then write
#                                          the record (sha256, size, source commit, `wj --version` key) to RECORD.md
#                                          (default: stdout). The `wj` asked for its version is $WJ, else this
#                                          checkout's built `wj` (release, then debug), else the `wj` on PATH.
#   gpu-worker-kit.sh check RECORD.md BIN  the kit test: BIN's sha256 and size equal the record; `serve` refuses an
#                                          extra argument; BIN refuses to start with DYLD_INSERT_LIBRARIES set; on
#                                          macOS `otool -L` lists only system libraries; the record's source commit is a
#                                          bare commit sha (not "uncommitted" or "unknown"); BIN is not a
#                                          `software-adapter-for-tests` or
#                                          `noncompliant-adapter-for-tests` build. Exit 0 only if all hold.
#
# On shared machines run it through the build slot. Location-agnostic: any checkout path, any current directory.
set -u
here=$(cd "$(dirname "$0")/.." && pwd) || exit 1

sha() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
size() { wc -c <"$1" | tr -d ' '; }
target_dir() {
    (cd "$here" && cargo metadata --format-version 1 --no-deps 2>/dev/null) | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p'
}
exe() { case "$(uname -s 2>/dev/null)" in MINGW* | MSYS* | CYGWIN*) echo "$1.exe" ;; *) echo "$1" ;; esac; }

record() {
    out=${1:-}
    (cd "$here" && cargo build --release -p wj-gpu-worker --features wgpu --bin wj-gpu-worker) || { echo "gpu-worker-kit: build failed" >&2; exit 1; }
    t=$(target_dir)
    [ -n "$t" ] || { echo "gpu-worker-kit: no target directory from cargo metadata" >&2; exit 1; }
    bin="$t/release/$(exe wj-gpu-worker)"
    [ -f "$bin" ] || { echo "gpu-worker-kit: no binary at $bin" >&2; exit 1; }
    commit=$(git -C "$here" rev-parse HEAD 2>/dev/null || echo unknown)
    if [ -n "$(git -C "$here" status --porcelain --untracked-files=no 2>/dev/null)" ]; then
        commit="$commit (with uncommitted changes: not a landed build)"
    fi
    wj=${WJ:-}
    if [ -z "$wj" ]; then
        for c in "$t/release/$(exe wj)" "$t/debug/$(exe wj)"; do [ -x "$c" ] && { wj=$c; break; }; done
    fi
    [ -n "$wj" ] || wj=$(command -v wj 2>/dev/null || true)
    if [ -n "$wj" ]; then wjv="$("$wj" --version 2>/dev/null | head -n 1) (from $wj)"; else wjv="not recorded (no wj found; set WJ=)"; fi
    body=$(cat <<EOF
# wj-gpu-worker build record

Written by \`scripts/gpu-worker-kit.sh record\`; checked by \`scripts/gpu-worker-kit.sh check RECORD.md <binary>\`.
Install steps: design/interp-gpu-worker.md §6 (the owner installs; agents never do).

| field | value |
|---|---|
| binary | wj-gpu-worker |
| sha256 | $(sha "$bin") |
| size | $(size "$bin") |
| source commit | $commit |
| wj --version | $wjv |
| worker --version | $("$bin" --version 2>/dev/null) |
| build | cargo build --release -p wj-gpu-worker --features wgpu |
| rustc | $(rustc -V 2>/dev/null) |
| host | $(uname -sm 2>/dev/null) |
| built at (UTC) | $(date -u +%Y-%m-%dT%H:%M:%SZ) |
| built binary | $bin |
EOF
)
    if [ -n "$out" ]; then printf '%s\n' "$body" >"$out" && echo "gpu-worker-kit: wrote $out"; else printf '%s\n' "$body"; fi
}

field() { sed -n "s/^| $1 | \(.*\) |\$/\1/p" "$2" | head -n 1; }

check() {
    rec=$1; bin=$2; bad=0
    [ -f "$rec" ] && [ -f "$bin" ] || { echo "usage: gpu-worker-kit.sh check RECORD.md BIN" >&2; exit 2; }
    want=$(field sha256 "$rec"); got=$(sha "$bin")
    if [ -n "$want" ] && [ "$want" = "$got" ]; then echo "ok    sha256 $got"; else echo "FAIL  sha256 $got, record says ${want:-nothing}"; bad=1; fi
    want=$(field size "$rec"); got=$(size "$bin")
    if [ "$want" = "$got" ]; then echo "ok    size $got"; else echo "FAIL  size $got, record says ${want:-nothing}"; bad=1; fi
    # the record must name a landed commit: a bare sha (the sha of a clean checkout), never "uncommitted" or "unknown"
    commit=$(field 'source commit' "$rec")
    if printf '%s' "$commit" | grep -Eq '^[0-9a-f]{7,64}$'; then echo "ok    source commit $commit"; else echo "FAIL  source commit is '${commit:-nothing}': not a landed build (uncommitted or unknown)"; bad=1; fi
    # a test-only build (software adapters allowed) is never a kit binary
    if "$bin" --version 2>/dev/null | grep -q 'TEST BUILD\|software-adapter-for-tests\|noncompliant-adapter-for-tests'; then echo "FAIL  binary is a test build (software-adapter-for-tests or noncompliant-adapter-for-tests)"; bad=1; else echo "ok    not a software-adapter test build"; fi
    "$bin" serve extra >/dev/null 2>&1; rc=$?
    if [ $rc -eq 2 ]; then echo "ok    serve refuses an extra argument"; else echo "FAIL  serve with an extra argument exited $rc (want 2)"; bad=1; fi
    # an empty value: the worker must refuse the variable's presence, and dyld loads nothing. Bounded, in case the
    # refusal is gone and a device makes it serve.
    DYLD_INSERT_LIBRARIES= "$bin" serve >/dev/null 2>&1 &
    pid=$!; ( sleep 20; kill "$pid" 2>/dev/null ) >/dev/null 2>&1 & dog=$!
    wait "$pid"; rc=$?; kill "$dog" 2>/dev/null; wait "$dog" 2>/dev/null
    if [ $rc -eq 4 ]; then echo "ok    refuses to start with DYLD_INSERT_LIBRARIES set"; else echo "FAIL  with DYLD_INSERT_LIBRARIES set, serve exited $rc (want 4)"; bad=1; fi
    if [ "$(uname -s)" = Darwin ]; then
        other=$(otool -L "$bin" | tail -n +2 | awk '{print $1}' | grep -v '^/usr/lib/\|^/System/Library/' || true)
        if [ -z "$other" ]; then echo "ok    otool -L lists only system libraries"; else echo "FAIL  non-system libraries: $other"; bad=1; fi
    fi
    [ $bad -eq 0 ] && echo "kit check: PASS" || echo "kit check: FAIL"
    return $bad
}

case ${1:-} in
    record) shift; record "$@" ;;
    check) shift; [ $# -eq 2 ] || { echo "usage: gpu-worker-kit.sh check RECORD.md BIN" >&2; exit 2; }; check "$1" "$2" ;;
    *) echo "usage: gpu-worker-kit.sh record [RECORD.md] | check RECORD.md BIN" >&2; exit 2 ;;
esac
