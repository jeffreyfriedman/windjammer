#!/usr/bin/env bash
# Recompute the architecture baselines and generated dependency graph.
#   scripts/update-architecture-baselines.sh            shrink only: refuses to raise any number
#   scripts/update-architecture-baselines.sh --rebase   reset baselines to the measured numbers
#                                                       (integrator only, after merging branches)
# Writes docs/architecture-allowlist.toml (the single baseline data file)
# (the dependency graph deps.{md,dot} is no longer committed: scripts/docs_gen.sh --out). New top-level src modules must first be added to
# docs/MODULE_MAP.toml (layer, allowed_imports) with a MODULE.md.
# Source of truth: tests/architecture.rs.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
  --rebase) test_name=rebaseline_architecture_baselines ;;
  "")       test_name=regenerate_architecture_baselines ;;
  *) echo "usage: $0 [--rebase]" >&2; exit 2 ;;
esac
. "$(pwd)/scripts/lib/test-count.sh"
log=$(mktemp "${TMPDIR:-/tmp}/arch-baselines.XXXXXX")
cargo test --release --test all "architecture::${test_name}" -- --ignored >"$log" 2>&1 || { cat "$log"; rm -f "$log"; exit 1; }
cat "$log"
tc_require "$log" || { rm -f "$log"; exit 1; }
rm -f "$log"
echo "Updated docs/architecture-allowlist.toml"
