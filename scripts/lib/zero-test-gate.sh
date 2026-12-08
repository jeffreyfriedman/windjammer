#!/bin/sh
# zero-test-gate.sh: fails on any CALL SITE under scripts/ that runs `cargo test|mutants|llvm-cov ... -- <filter>`
# without the zero-test guard (a filter matching 0 tests exits 0 and would count as a pass).
#   .sh: the call must write its output to a log (`>LOG` or `tee LOG`); the FIRST later line that runs
#        `tc_require LOG` / `tc_sum LOG` (lib/test-count.sh, exact LOG token, comments ignored) guards it, and no
#        other command may write the same LOG in between (a reused log would hide the first call's result).
#   .wj: a passed_in / passed_count call within the 10 lines after the call (comments ignored).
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
    function iscall(s) { return s ~ /cargo[ "]+(test|mutants|llvm-cov)/ && (s ~ /-- +["$A-Za-z_]/ || s ~ /--[ \t]*\\?$/) }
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
    { raw[NR] = $0; s[NR] = strip($0) }
    END {
        for (n = 1; n <= NR; n++) {
            if (!iscall(s[n])) continue
            if (raw[n] ~ /zero-test-ok:[ \t]*[^ \t]/ || (n > 1 && raw[n-1] ~ /zero-test-ok:[ \t]*[^ \t]/)) continue
            ok = 0
            if (kind == "wj") {
                for (m = n; m <= n + 10 && m <= NR; m++) if (s[m] ~ /passed_in|passed_count/) ok = 1
            } else {
                lg = logof(s[n])
                if (lg != "") {
                    for (m = n + 1; m <= NR; m++) {
                        if (guards(s[m], lg)) { ok = 1; break }
                        if (writes(s[m], lg)) break
                    }
                    # the call line itself may carry the guard after the redirect (`cmd >LOG; tc_require LOG`)
                    if (!ok && guards(s[n], lg)) ok = 1
                }
            }
            if (!ok) {
                printf "UNGUARDED filtered test run at %s:%d (send its output to its own log and run tc_require LOG next; lib/test-count.sh)\n    %s\n", file, n, substr(s[n], 1, 150)
                bad = 1
            }
        }
        exit bad
    }' "$f" || bad=1
done
[ "$bad" -eq 0 ] && echo "zero-test gate: ok"
[ "$bad" -eq 0 ]
