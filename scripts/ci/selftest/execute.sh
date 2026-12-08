#!/bin/sh
# fake history-rewrite/execute.sh for the selftest: `phase1-build windjammer` mirrors src (the identity "scrub"),
# writes the commit-map and a CLEAN verify file, like the real phase1 does.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
src="$here/../src"
[ "$1" = phase1-build ] || { echo "fake execute.sh: only phase1-build"; exit 2; }
[ ! -e "$SCRATCH/fail" ] || { echo "fake execute.sh: forced failure"; exit 3; }
m="$SCRATCH/windjammer.git"
rm -rf "$m"
git clone -q --mirror "$src" "$m"
mkdir -p "$SCRATCH/backup-pre-rewrite/windjammer.filter-repo-maps"
{ echo "old new"; git -C "$m" rev-list --all | awk '{print $1" "$1}'; } > "$SCRATCH/backup-pre-rewrite/windjammer.filter-repo-maps/commit-map"
echo "CLEAN $m" > "$SCRATCH/windjammer.verify"
