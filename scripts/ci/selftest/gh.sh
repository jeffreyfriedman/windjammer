#!/bin/sh
# fake gh for the selftest: `run list` prints ghstate/runs.json, `run download ID --dir D` copies ghstate/dl/ID/ into D
d=$(cd "$(dirname "$0")" && pwd)/ghstate
case "$1 $2" in
  "run list") cat "$d/runs.json" ;;
  "run download")
    id=$3; shift 3; dir=
    while [ $# -gt 0 ]; do if [ "$1" = --dir ]; then dir=$2; fi; shift; done
    [ -d "$d/dl/$id" ] || { echo "no such run" >&2; exit 1; }
    cp -R "$d/dl/$id/." "$dir/" ;;
  "api repos"*) cat "$d/jobs.txt" 2>/dev/null || true ;;
  "run view") echo "shard completed success" ;;
  *) echo "fake gh: unsupported: $*" >&2; exit 2 ;;
esac
