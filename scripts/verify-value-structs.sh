#!/bin/sh
# verify-value-structs.sh: ADR-0031 "Value structs" (surface structs with fields cross as their fields).
# Run from anywhere: scripts/verify-value-structs.sh   (ONE slot2 invocation, one private cargo target; no build outside it)
#   1. build and run the targeted tests: the crate_host and rust_surface lib suites and the interpreter_rust_crates
#      integration target (value struct round trips, interpreted == compiled; the field-mismatch build error; opaque handles)
#   2. mutation check: each mutation must make a SPECIFIC test report "test result: FAILED" by assertion. The tree is
#      restored after each one.
#        valuestruct-order   encoder walks the fields in reverse -> the two-u32 round trip prints the wrong values
#        valuestruct-opaque  a field-less struct is taken as a value -> the opaque handle tests fail
# On a CI lane (no slot2), commit each mutation on its own branch and run the same test names there (see the PR).
# Exit 0 only if 1 passes and every mutation is caught. Output ends with a one-line result.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)   # the repository root: this file lives in scripts/
if [ "${1:-}" != "--inner" ]; then
  SLOT2=${WJ_SLOT2_BIN:-}
  [ -n "$SLOT2" ] || SLOT2=$(command -v slot2.sh 2>/dev/null || true)
  if [ -z "$SLOT2" ] || [ ! -x "$SLOT2" ]; then
    echo "verify-value-structs.sh: slot2.sh not found: set WJ_SLOT2_BIN to its path or put it on PATH" >&2
    exit 2
  fi
  export WJ_VERIFY_ROOT="$ROOT"
  exec "$SLOT2" run -k value-structs -- sh "$ROOT/scripts/verify-value-structs.sh" --inner
fi

. "$ROOT/scripts/lib/test-count.sh"
cd "${WJ_VERIFY_ROOT:-$ROOT}" || exit 2
T=$(mktemp -d "${TMPDIR:-/tmp}/value-structs.XXXXXX") || exit 2
W=src/interpreter/crate_host/wire.rs
S=src/package/rust_surface.rs
FILES="$W $S"
git diff --quiet -- $FILES || { echo "refusing to run: uncommitted changes in $FILES (the mutation step restores with git checkout)"; exit 2; }
restore() { git checkout -q -- $FILES; }
trap 'restore; rm -rf "$T"' EXIT INT TERM

fail=0
step() { echo "=== $*"; }
LIB_TESTS="crate_host rust_surface"

step "1. build + targeted tests"
cargo test --release --lib -- $LIB_TESTS >"$T/lib.log" 2>&1; tail -5 "$T/lib.log"
tc_require "$T/lib.log" && grep -q "test result: ok" "$T/lib.log" && ! grep -q "test result: FAILED" "$T/lib.log" || { echo "FAIL: lib tests"; fail=1; }
grep -q "a_value_struct_crosses_as_a_tuple_of_its_fields_in_declaration_order" "$T/lib.log" || { echo "FAIL: the value struct wire tests did not run"; fail=1; }
cargo test --release --test interpreter_rust_crates >"$T/it.log" 2>&1; tail -5 "$T/it.log"
tc_require "$T/it.log" && grep -q "test result: ok" "$T/it.log" && ! grep -q "test result: FAILED" "$T/it.log" || { echo "FAIL: interpreter_rust_crates"; fail=1; }

# mutate NAME FILE FROM TO TARGET-ARGS EXPECT   (EXPECT: a test name that must be among the failures)
mutate() {
  name=$1; file=$2; from=$3; to=$4; args=$5; expect=$6
  cp "$file" "$T/orig"
  perl -0pi -e 'BEGIN { $a = shift; $b = shift } s/\Q$a\E/$b/' "$from" "$to" "$file"
  if cmp -s "$file" "$T/orig"; then echo "FAIL: mutation '$name' did not apply (the source text moved)"; fail=1; return; fi
  # shellcheck disable=SC2086
  cargo test --release $args >"$T/m.log" 2>&1
  if grep -q "test result: FAILED" "$T/m.log" && grep -q "$expect \.\.\. FAILED" "$T/m.log"; then
    echo "caught:  $name  ($(grep -c '\.\.\. FAILED' "$T/m.log") failing tests)"
  else
    echo "FAIL: mutation '$name' SURVIVED (or only broke the build, or $expect did not fail); see $T/m.log"; tail -5 "$T/m.log"; fail=1
  fi
  cp "$T/orig" "$file"
}

step "2. mutation check"
mutate valuestruct-order $W 'fields.iter()
}' 'fields.iter().rev()
}' "--test interpreter_rust_crates" a_two_u32_value_struct_crosses_in_declaration_order
grep -q "assertion" "$T/m.log" || { echo "FAIL: valuestruct-order went red without an assertion (a decode error does not count)"; fail=1; }
mutate valuestruct-opaque $S '!decl.fields.is_empty()
}' 'true
}' "--test interpreter_rust_crates" opaque_values_live_in_the_host_and_match_the_compiled_build

echo "=== result: $([ "$fail" -eq 0 ] && echo PASS || echo FAIL) (value-structs)"
[ "$fail" -eq 0 ]
