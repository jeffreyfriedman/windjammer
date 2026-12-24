#!/bin/sh
# aggregate.sh: judge the shard records of an offloaded run (jq + sh: the aggregate runner has no wj build).
#   aggregate.sh MATRIX.json SHARDS_DIR TESTED_SHA [KNOWN_FAILURES_FILE] > result.json
# Used by the aggregate job of .github/workflows/offload.yml AND by `scripts/wj/ci.wj fetch` on the downloaded files, so
# the rule exists once. Rules (docs/dev/offload-ci.md):
#   - every planned (os, kind, shard) has exactly one shard.json; none is extra
#   - every record says tested_sha == TESTED_SHA
#   - no shard ran 0 tests (suite/tests: ok + failed == 0) or tested 0 mutants, none reports its own problems
#   - per OS the suite shards agree on listed_total, the union of their expected sets has exactly listed_total names, and
#     every expected name was executed or ignored (a coverage hole is red); `step::` names (a suite shard's #steps, such as
#     the per-PR #platform-cfg) are not listed tests: they must run, but do not count toward listed_total
#   - per OS, the union of the shards' duplicate_names (a name `--list` printed twice: a doubled test attribute; a record
#     without the field counts as none) is one finding, never one per shard: the shards stay green, the run is red (exit 12)
#   - failures minus the known-failures file are new_failures
# Exit: 0 green, 1 only new failures, 11 a record for another sha, 12 missing shard / zero tests / coverage hole / duplicate test names.
set -u
[ $# -ge 3 ] || { echo "usage: aggregate.sh MATRIX.json SHARDS_DIR TESTED_SHA [KNOWN_FAILURES_FILE]" >&2; exit 4; }
matrix=$1; dir=$2; sha=$3; known=${4:-}
command -v jq >/dev/null 2>&1 || { echo "aggregate.sh: jq is required" >&2; exit 4; }
tmp=$(mktemp -d "${TMPDIR:-/tmp}/wj-agg.XXXXXX") || exit 4
trap 'rm -rf "$tmp"' EXIT
find "$dir" -name shard.json -type f 2>/dev/null | sort > "$tmp/files"
if [ -s "$tmp/files" ]; then
    while read -r f; do cat "$f"; echo; done < "$tmp/files" | jq -s '.' > "$tmp/shards.json" 2>"$tmp/err" \
        || { echo "aggregate.sh: unreadable shard.json: $(cat "$tmp/err")" >&2; echo '[]' > "$tmp/shards.json"; echo 1 > "$tmp/bad"; }
else
    echo '[]' > "$tmp/shards.json"
fi
if [ -n "$known" ] && [ -f "$known" ]; then
    grep -v '^[[:space:]]*#' "$known" | grep -v '^[[:space:]]*$' | jq -R . | jq -s . > "$tmp/known.json"
else
    echo '[]' > "$tmp/known.json"
fi
jq -n --slurpfile m "$matrix" --slurpfile s "$tmp/shards.json" --slurpfile k "$tmp/known.json" --arg sha "$sha" \
     --argjson bad "$([ -f "$tmp/bad" ] && echo true || echo false)" '
  ($m[0].include) as $plan | ($s[0]) as $shards | ($k[0]) as $known
  | def key: "\(.os)#\(.shard)";
    ($plan | map(key)) as $planned
  | ($shards | map(key)) as $got
  # problems, each tagged with its exit class: 11 wrong sha, 12 coverage / zero / missing
  | ([ $plan[] | select(. as $p | ($got | index($p | key)) == null) | {c: 12, t: "missing shard record \(key)"} ]
     + [ $got | group_by(.) | .[] | select(length > 1) | {c: 12, t: "duplicate shard record \(.[0])"} ]
     + [ $got[] | select(. as $g | ($planned | index($g)) == null) | {c: 12, t: "unplanned shard record \(.)"} ]
     + (if $bad then [{c: 12, t: "an unreadable shard.json"}] else [] end)
     + [ $shards[] | select(.tested_sha != $sha) | {c: 11, t: "shard \(key) tested_sha \(.tested_sha) != \($sha)"} ]
     + [ $shards[] | select(.kind == "mutants" and ((.mutants_tested // 0) == 0)) | {c: 12, t: "shard \(key) tested 0 mutants"} ]
     + [ $shards[] | select(.kind != "mutants" and ((.ran.ok // 0) + (.ran.failed // 0)) == 0) | {c: 12, t: "shard \(key) ran 0 tests"} ]
     + [ $shards[] | select(.kind != "mutants" and ((.ran.passed_lines // -1) != (.ran.ok // 0))) | {c: 12, t: "shard \(key) passed_lines \(.ran.passed_lines // "missing") != ok \(.ran.ok // 0) (a lost or doubled result line)"} ]
     + [ $shards[] | select((.problems // []) | length > 0) | {c: 12, t: "shard \(key) reports: \(.problems | join("; "))"} ]
     + [ $shards | group_by(.os)[] | select(.[0].kind == "suite")
         | . as $o | .[0].os as $os
         | ($o | map(.listed_total) | unique) as $lt
         | ($o | map(.expected) | add | unique) as $exp
         | ($exp | map(select(startswith("step::") | not))) as $listed_exp
         | ($o | map(.executed + .ignored_names) | add | unique) as $ran
         | ($o | map(.duplicate_names // []) | add | unique) as $dups
         | (if ($lt | length) != 1 then {c: 12, t: "\($os): shards disagree on listed_total \($lt)"} else empty end),
           (if ($lt | length) == 1 and ($listed_exp | length) != $lt[0] then {c: 12, t: "\($os): union of expected has \($listed_exp | length) names, listed \($lt[0]) (coverage hole)"} else empty end),
           (if ($o | map((.expected | map(select(startswith("step::") | not)) | length)) | add) != ($listed_exp | length) then {c: 12, t: "\($os): the shards expect \($o | map((.expected | map(select(startswith("step::") | not)) | length)) | add) tests in total, the union holds \($listed_exp | length) (a test is in more than one shard)"} else empty end),
           (if ($dups | length) > 0 then {c: 12, t: "\($os): duplicate test names in the list: \($dups | join(", ")) (each counted once for coverage)"} else empty end),
           (if ($exp - $ran | length) > 0 then {c: 12, t: "\($os): \($exp - $ran | length) expected tests never executed, first \(($exp - $ran)[0])"} else empty end) ]
    ) as $problems
  | ($shards | map(.failed_names // []) | add // [] | unique) as $failed
  | ($failed - $known) as $new
  | ($shards | map((.executed // [])) | add // [] | unique) as $executed
  | (($known - $failed) | map(select(. as $t | $executed | index($t) != null))) as $fixed
  | { tested_sha: $sha,
      conclusion: (if ($problems | length) > 0 then "incomplete" elif ($new | length) > 0 then "red" else "green" end),
      per_os: ($shards | group_by(.os) | map({key: .[0].os, value: {
          listed: (map(.listed_total // 0) | max), shards: length,
          ok: (map(.ran.ok // 0) | add), failed: (map(.ran.failed // 0) | add), ignored: (map(.ran.ignored // 0) | add),
          mutants_tested: (map(.mutants_tested // 0) | add) }}) | from_entries),
      new_failures: $new, fixed: $fixed,
      problems: ($problems | map(.t)),
      exit_class: (if ($problems | map(.c) | index(11)) != null then 11
                   elif ($problems | length) > 0 then 12
                   elif ($new | length) > 0 then 1 else 0 end) }
' > "$tmp/result.json" || { echo "aggregate.sh: jq failed" >&2; exit 4; }
cat "$tmp/result.json"
exit "$(jq -r '.exit_class' "$tmp/result.json")"
