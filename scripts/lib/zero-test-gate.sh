#!/bin/sh
# zero-test-gate.sh: fails on any CALL SITE under scripts/ that runs `cargo test|mutants|llvm-cov ... -- <filter>`
# without the zero-test guard (a filter matching 0 tests exits 0 and would count as a pass).
#   .sh: the call must write its output to a log (`>LOG` or `tee LOG`); the FIRST later line that runs
#        `tc_require LOG` / `tc_sum LOG` (lib/test-count.sh, exact LOG token, comments ignored) guards it, and no
#        other command may write the same LOG in between (a reused log would hide the first call's result).
#   .wj: a passed_in / passed_count call within 40 lines of the call (comments ignored).
#   The tc_require/tc_sum result must be used (|| exit, if, &&, ; rc=$?, or a bare call under set -e); `|| true`,
#   `; true`, a pipe, or a bare call without set -e discards it and fails.
#   Either: `zero-test-ok: REASON` (REASON non-empty) on the call line or the line above exempts one call.
# Usage: zero-test-gate.sh [SCRIPTS_DIR]   (default: the scripts/ directory this file lives in)
D=${1:-$(cd "$(dirname "$0")/.." && pwd)}
bad=0
for f in $(find "$D" \( -name '*.sh' -o -name '*.wj' \) -not -path '*/lib/*' | sort); do
    case "$f" in *.wj) kind=wj ;; *) kind=sh ;; esac
    awk -v kind="$kind" -v file="$f" '
    # drop a trailing comment: "#" (sh) or "//" (wj) outside quotes, at line start or after whitespace
    function strip(s,   i, c, q, out, p) {
        q = ""; out = ""
        for (i = 1; i <= length(s); i++) {
            c = substr(s, i, 1)
            if (q != "") { if (c == q) q = ""; out = out c; continue }
            if (c == "\"" || c == "\047") { q = c; out = out c; continue }
            p = (i == 1) ? " " : substr(s, i - 1, 1)
            if (kind == "sh" && c == "#" && p ~ /[ \t;]/) break
            if (kind == "wj" && c == "/" && substr(s, i, 2) == "//") break
            out = out c
        }
        return out
    }
    # a filtered run: `cargo [+toolchain] test|nextest run|mutants|llvm-cov` with ` -- filter`, a trailing ` --`, or
    # (test / nextest run) a positional filter before any `--`
    function iscall(s,   a, n, i, t, skipv, pre) {
        if (s !~ /cargo[ "]+(\+[^ ]+[ ]+)?(test|nextest[ ]+run|mutants|llvm-cov)/) return 0
        if (s ~ /-- +["$A-Za-z_]/ || s ~ /--[ \t]*\\?$/) return 1
        if (s !~ /cargo[ "]+(\+[^ ]+[ ]+)?(test|nextest[ ]+run)/) return 0
        pre = s; sub(/cargo[ "]+(\+[^ ]+[ ]+)?(test|nextest[ ]+run).*/, "", pre)
        # prose like `step "no filtered cargo test run outside ..."` is not a command: cargo must start one
        if (pre !~ /(^|[;&|({"]|then|do|else|if|!)[ \t]*$/) return 0
        sub(/.*cargo[ "]+(\+[^ ]+[ ]+)?(test|nextest[ ]+run)/, "", s)
        if (pre ~ /"[ \t]*$/) sub(/".*/, "", s)      # cargo opened a quoted string: it ends at the closing quote
        sub(/[;&|<>].*/, "", s); sub(/[ \t]+[0-9]$/, "", s)
        n = split(s, a, /[ \t]+/); skipv = 0
        for (i = 1; i <= n; i++) {
            t = a[i]; gsub(/^"+|"+$/, "", t)
            if (t == "" ) continue
            if (t ~ /^([0-9]?>|\||;|&|\)|#|\\$)/) break
            if (t == "--") break
            if (skipv) { skipv = 0; continue }
            if (t ~ /^(--test|--features|-F|-p|--package|--bin|--example|--bench|--target|--profile|-j|--jobs|--manifest-path|--target-dir|--exclude|--color|--message-format|--config|-Z|--cargo-profile|--workspace-filter|-E|--filterset)$/) { skipv = 1; continue }
            if (t ~ /^-/) continue
            return 1
        }
        return 0
    }
    function logof(s,   t) {
        if (match(s, /(tee +|[^&0-9>]>) *"?[^" ;|&]+/) == 0) return ""
        t = substr(s, RSTART, RLENGTH); sub(/^(tee +|[^&0-9>]>) */, "", t); gsub(/"/, "", t)
        return (t == "/dev/null") ? "" : t
    }
    function writes(s, lg,   t) {   # does s redirect into / tee log (exact token)?
        t = s; gsub(/"/, "", t)
        return index(t, ">" lg) > 0 || index(t, "> " lg) > 0 || index(t, "tee " lg) > 0
    }
    function guards(s, lg,   p, r, c) {   # tc_require/tc_sum applied to exactly log
        if (match(s, /tc_(require|sum)[ \t]+/) == 0) return 0
        r = substr(s, RSTART + RLENGTH); gsub(/^"/, "", r)
        if (substr(r, 1, length(lg)) != lg) return 0
        c = substr(r, length(lg) + 1, 1)
        return (c == "" || c !~ /[A-Za-z0-9_.\/-]/)
    }
    # is the tc_require / tc_sum result used (not discarded) on this line?
    function used(s,   p, pre, post) {
        p = match(s, /tc_(require|sum)/); pre = substr(s, 1, p - 1); post = substr(s, p)
        if (post ~ /(\|\||;|&&)[ \t]*(true|:)([ \t;)}]|$)/) return 0
        if (post ~ /[^|]\|[^|]/) return 0
        if (pre ~ /(if|!|&&|\|\||while|until|\$\()[ \t]*$/) return 1
        if (post ~ /\|\||&&|;[ \t]*[A-Za-z_]+=\$\?|;[ \t]*(exit|return)/) return 1
        return sete
    }
    { raw[NR] = $0; s[NR] = strip($0); if (kind == "sh" && s[NR] ~ /^[ \t]*set +-[A-Za-z]*e/) sete = 1 }
    END {
        for (n = 1; n <= NR; n++) {
            if (!iscall(s[n])) continue
            if (raw[n] ~ /zero-test-ok:[ \t]*[^ \t]/ || (n > 1 && raw[n-1] ~ /zero-test-ok:[ \t]*[^ \t]/)) continue
            ok = 0; why = ""
            if (kind == "wj") {
                for (m = (n > 5 ? n - 5 : 1); m <= n + 40 && m <= NR; m++) if (s[m] ~ /passed_in|passed_count/) ok = 1
            } else {
                lg = logof(s[n])
                if (lg != "") {
                    for (m = n + 1; m <= NR; m++) {
                        if (guards(s[m], lg)) { ok = used(s[m]); if (!ok) why = " (the tc_require result is discarded: use || exit, if, &&, or rc=$?)"; break }
                        if (writes(s[m], lg)) break
                    }
                    # the call line itself may carry the guard after the redirect (`cmd >LOG; tc_require LOG`)
                    if (!ok && why == "" && guards(s[n], lg)) ok = used(s[n])
                }
            }
            if (!ok) {
                printf "UNGUARDED filtered test run at %s:%d (send its output to its own log and run tc_require LOG next; lib/test-count.sh)%s\n    %s\n", file, n, why, substr(s[n], 1, 150)
                bad = 1
            }
        }
        exit bad
    }' "$f" || bad=1
done
[ "$bad" -eq 0 ] && echo "zero-test gate: ok"
[ "$bad" -eq 0 ]
