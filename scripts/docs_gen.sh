#!/usr/bin/env bash
# Regenerate (or verify) generated documentation. See docs/CONTRIBUTING-docs.md.
#   scripts/docs_gen.sh --build          build the published pages in place (reference, book reference, llms*.txt, error catalog; gitignored)
#   scripts/docs_gen.sh                  also builds them, and rewrites <!-- wj:gen --> regions
#   scripts/docs_gen.sh --check          fail on drift (what CI runs)
#   scripts/docs_gen.sh --out [DIR]      build the published, never-committed artifacts (metrics.json, deps.md, deps.dot) into DIR (default target/docs-gen)
#   scripts/docs_gen.sh --verify         run every docs check (gen, regions, fences, links, claims, freshness)
#   scripts/docs_gen.sh --update-baseline  re-record ratchet baselines in docs/docs-truth.toml
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
run() { cargo run --release --quiet --bin wj-docs -- "$@"; }
case "${1:-}" in
  --build) run build ;;
  --check) run gen --check ;;
  --out) shift; run gen --out "$@" ;;
  --verify) run check ;;
  --update-baseline) run update-baseline ;;
  "") run gen ;;
  *) echo "usage: $0 [--build|--check|--verify|--out [DIR]|--update-baseline]" >&2; exit 2 ;;
esac
