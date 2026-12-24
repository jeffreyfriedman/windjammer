#!/usr/bin/env bash
# Self-check of `gpu-worker-kit.sh check` on a stand-in binary: a good record passes; a record whose source commit is
# "uncommitted" or "unknown", or a binary that says it is a software-adapter test build, fails. Exit 0 when all hold.
set -u
here=$(cd "$(dirname "$0")" && pwd) || exit 1
kit="$here/gpu-worker-kit.sh"
d="${TMPDIR:-/tmp}/wj-kit-selftest-$$"; mkdir -p "$d" || exit 1
trap 'rm -rf "$d"' EXIT
mkbin() { # mkbin PATH VERSION
    cat >"$1" <<EOS
#!/bin/sh
[ -n "\${DYLD_INSERT_LIBRARIES+x}" ] && exit 4
case "\$1" in --version) echo "$2";; serve) [ \$# -gt 1 ] && exit 2;; esac
exit 0
EOS
    chmod +x "$1"
}
sha() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }
rec() { # rec BIN COMMIT -> record path
    printf '| sha256 | %s |\n| size | %s |\n| source commit | %s |\n' "$(sha "$1")" "$(wc -c <"$1" | tr -d ' ')" "$2" >"$d/rec.md"
}
fail=0
# say LABEL WANT PATTERN: the check's output must (WANT=yes) or must not (WANT=no) contain PATTERN
say() {
    if printf '%s\n' "$out" | grep -q "$3"; then got=yes; else got=no; fi
    if [ "$got" = "$2" ]; then echo "ok    $1"; else echo "FAIL  $1"; printf "%s\n" "$out" | sed "s/^/      /"; fail=1; fi
}
sha_good=0123456789abcdef0123456789abcdef01234567
mkbin "$d/good" "wj-gpu-worker 0.1.0 (protocol 1)"
rec "$d/good" "$sha_good"; out=$("$kit" check "$d/rec.md" "$d/good" 2>&1)
say "a landed commit is accepted" yes "^ok    source commit"
say "a plain build is accepted" yes "^ok    not a software-adapter test build"
# (the DYLD line is not judged here: macOS strips DYLD_* before a shell script runs)
say "a plain build trips none of the record, size, commit, test-build or argument checks" no "^FAIL  \(sha256\|size\|source\|binary\|serve\)"
for c in "uncommitted" "unknown" "$sha_good (with uncommitted changes: not a landed build)"; do
    rec "$d/good" "$c"; out=$("$kit" check "$d/rec.md" "$d/good" 2>&1)
    say "source commit '$c' fails the check" yes "^FAIL  source commit"
    printf '%s\n' "$out" | grep -q "^kit check: FAIL" || { echo "FAIL  overall result not FAIL for '$c'"; fail=1; }
done
mkbin "$d/test" "wj-gpu-worker 0.1.0 (protocol 1) TEST BUILD software-adapter-for-tests"
rec "$d/test" "$sha_good"; out=$("$kit" check "$d/rec.md" "$d/test" 2>&1)
say "a software-adapter test build fails the check" yes "^FAIL  binary is a test build"
mkbin "$d/nc" "wj-gpu-worker 0.1.0 (protocol 1) TEST BUILD noncompliant-adapter-for-tests"
rec "$d/nc" "$sha_good"; out=$("$kit" check "$d/rec.md" "$d/nc" 2>&1)
say "a noncompliant-adapter test build fails the check" yes "^FAIL  binary is a test build"
[ $fail -eq 0 ] && echo "kit self-test: PASS" || echo "kit self-test: FAIL"
exit $fail
