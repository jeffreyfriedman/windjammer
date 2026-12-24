#!/usr/bin/env bash
# Crate package sizes against the crates.io limit. The same commands as the crate-size-check job of .github/workflows/test.yml,
# kept as a script so a lane (scripts/ci/jobs/gatespackage.steps) runs them too. GNU stat: Linux only.
# Unlike the inline job, a crate whose `cargo package --list` fails is a failure here (the inline pipeline hides that status and reads 0 KB).
cd "$(dirname "$0")/../.."
MAX_SIZE_KB=10240  # 10 MB crates.io limit

echo "📦 Checking crate package sizes (limit: ${MAX_SIZE_KB} KB / 10 MB)..."
OVERSIZED=0

for crate_toml in Cargo.toml crates/*/Cargo.toml; do
  CRATE_DIR=$(dirname "$crate_toml")
  CRATE_NAME=$(grep '^name = ' "$crate_toml" | head -1 | sed 's/.*name = "\(.*\)"/\1/')

  if [ -z "$CRATE_NAME" ]; then
    continue
  fi

  # Count files and estimate size
  if ! PKG_LIST=$(cargo package --list --allow-dirty --manifest-path "$crate_toml" 2>/dev/null); then
    echo "❌ $CRATE_NAME: cargo package --list failed"
    OVERSIZED=$((OVERSIZED + 1))
    continue
  fi
  FILE_COUNT=$(printf '%s\n' "$PKG_LIST" | wc -l)
  TOTAL_SIZE=$(printf '%s\n' "$PKG_LIST" | \
    xargs -I{} sh -c "test -f \"$CRATE_DIR/{}\" && stat --printf='%s\n' \"$CRATE_DIR/{}\" 2>/dev/null || echo 0" | \
    awk '{sum+=$1} END {print int(sum/1024)}')

  if [ "$TOTAL_SIZE" -gt "$MAX_SIZE_KB" ]; then
    echo "❌ $CRATE_NAME: ${TOTAL_SIZE} KB ($FILE_COUNT files) — EXCEEDS LIMIT"
    OVERSIZED=$((OVERSIZED + 1))

    echo "  Largest directories:"
    printf '%s\n' "$PKG_LIST" | \
      sed 's|/[^/]*$||' | sort | uniq -c | sort -rn | head -5 | \
      while read count dir; do
        echo "    $count files in $dir/"
      done
  else
    echo "✅ $CRATE_NAME: ${TOTAL_SIZE} KB ($FILE_COUNT files)"
  fi
done

if [ $OVERSIZED -gt 0 ]; then
  echo ""
  echo "❌ $OVERSIZED crate(s) exceed the 10 MB crates.io limit or could not be packaged!"
  echo "   Fix: add entries to 'include' (whitelist) or 'exclude' in Cargo.toml"
  exit 1
fi
echo "✅ All crates within size limits"
