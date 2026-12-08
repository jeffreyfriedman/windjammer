#!/bin/sh
# verify-wire-blocks.sh: W3 (packed wire blocks, tag 13, and Vec<float>.to_f32s()).
# Run from anywhere: scripts/verify-wire-blocks.sh   (ONE slot2 invocation, one private cargo target; no build outside it)
#   1. build the lib and run the targeted tests: block_tests (wire), to_f32s_tests (seq), the crate_host and vecbody
#      suites (regression), and the interpreter method-parity gate (to_f32s must be in the known-method table)
#   2. dump the generated host source plus the host-side block tests and compile/run them with `rustc --test`
#   3. mutation check: each mutation must make a SPECIFIC test run report "test result: FAILED" (a mutation that does
#      not apply, or that only breaks the build, fails this script). The tree is restored after each one.
# Exit 0 only if 1 and 2 pass and every mutation is caught. Output ends with a one-line result.
# slot2.sh is found via $WJ_SLOT2_BIN, then `command -v slot2.sh`; otherwise the script stops with a message.
# Not covered here (open): the G7 52 MB timing test: see the commit notes.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)   # the repository root: this file lives in scripts/
if [ "${1:-}" != "--inner" ]; then
  SLOT2=${WJ_SLOT2_BIN:-}
  [ -n "$SLOT2" ] || SLOT2=$(command -v slot2.sh 2>/dev/null || true)
  if [ -z "$SLOT2" ] || [ ! -x "$SLOT2" ]; then
    echo "verify-wire-blocks.sh: slot2.sh not found: set WJ_SLOT2_BIN to its path or put it on PATH" >&2
    exit 2
  fi
  export WJ_VERIFY_ROOT="$ROOT"
  exec "$SLOT2" run -k wire-blocks -- sh "$ROOT/scripts/verify-wire-blocks.sh" --inner
fi

. "$ROOT/scripts/lib/test-count.sh"
cd "${WJ_VERIFY_ROOT:-$ROOT}" || exit 2
T=$(mktemp -d "${TMPDIR:-/tmp}/wire-blocks.XXXXXX") || exit 2
FILES="src/interpreter/crate_host/wire.rs src/interpreter/crate_host/host_runtime.in src/interpreter/vecbody.rs src/interpreter/value.rs src/interpreter/builtins/seq.rs"
git diff --quiet -- $FILES || { echo "refusing to run: uncommitted changes in $FILES (the mutation step restores with git checkout)"; exit 2; }
restore() { git checkout -q -- $FILES; }
trap 'restore; rm -rf "$T"' EXIT INT TERM

fail=0
step() { echo "=== $*"; }

LIB_TESTS="block_tests to_f32s_tests crate_host vecbody"
step "1. build + targeted tests"
cargo test --lib -- $LIB_TESTS >"$T/base.log" 2>&1; tail -25 "$T/base.log"
tc_require "$T/base.log" && grep -q "test result: ok" "$T/base.log" && ! grep -q "test result: FAILED" "$T/base.log" || { echo "FAIL: targeted lib tests"; fail=1; }
grep -q "block_tests::block_f32_round_trip_is_bit_exact" "$T/base.log" || { echo "FAIL: the block tests did not run (filter matched nothing)"; fail=1; }
grep -q "to_f32s_tests::to_f32s_rounds_to_nearest" "$T/base.log" || { echo "FAIL: the to_f32s tests did not run"; fail=1; }
cargo test --test all -- interpreter_method_parity >"$T/parity.log" 2>&1; tail -5 "$T/parity.log"
grep -q "test result: ok" "$T/parity.log" && tc_require "$T/parity.log" || { echo "FAIL: interpreter method parity"; fail=1; }

step "2. generated host: rustc --test"
rm -f "$T/host.rs"
DUMP="${TMPDIR:-/tmp}/wj-wire-blocks-host.rs"
rm -f "$DUMP"
cargo test --lib -- block_dump_host_for_rustc --ignored >/dev/null 2>&1   # zero-test-ok: a missing dump file fails the next line
[ -s "$DUMP" ] && cp "$DUMP" "$T/host.rs"
if [ -s "$T/host.rs" ]; then
  rustc --edition 2021 --test -A warnings "$T/host.rs" -o "$T/host_t" 2>&1 | tail -30
  "$T/host_t" 2>&1 | tee "$T/host.log" | tail -12
  grep -q "test result: ok. 4 passed" "$T/host.log" || { echo "FAIL: host-side block tests"; fail=1; }
else
  echo "FAIL: the host source was not dumped"; fail=1
fi

# mutate NAME FILE FROM TO RUNNER   (RUNNER: lib | host)
mutate() {
  name=$1; file=$2; from=$3; to=$4; runner=$5
  cp "$file" "$T/orig"
  perl -0pi -e 'BEGIN { $a = shift; $b = shift } s/\Q$a\E/$b/' "$from" "$to" "$file"
  if cmp -s "$file" "$T/orig"; then echo "FAIL: mutation '$name' did not apply (the source text moved)"; fail=1; return; fi
  if [ "$runner" = lib ]; then
    cargo test --lib -- $LIB_TESTS >"$T/m.log" 2>&1
    tc_require "$T/m.log" >/dev/null 2>&1 || grep -q "test result: FAILED" "$T/m.log" || { echo "FAIL: mutation '$name': 0 tests ran (filter matched nothing)"; fail=1; cp "$T/orig" "$file"; return; }
  else
    rm -f "$DUMP"; cargo test --lib -- block_dump_host_for_rustc --ignored >/dev/null 2>&1   # zero-test-ok: a missing dump fails the rustc step
    cp "$DUMP" "$T/mhost.rs" 2>/dev/null
    rustc --edition 2021 --test -A warnings "$T/mhost.rs" -o "$T/mhost_t" >"$T/m.log" 2>&1 && "$T/mhost_t" >>"$T/m.log" 2>&1
  fi
  if grep -q "test result: FAILED" "$T/m.log"; then
    echo "caught:  $name  ($(grep -c '\.\.\. FAILED' "$T/m.log") failing tests)"
  else
    echo "FAIL: mutation '$name' SURVIVED (or only broke the build); see $T/m.log"; tail -5 "$T/m.log"; fail=1
  fi
  cp "$T/orig" "$file"
}

step "3. mutation check"
W=src/interpreter/crate_host/wire.rs
H=src/interpreter/crate_host/host_runtime.in
mutate "to_f32s truncates instead of rounding" src/interpreter/value.rs \
  '    } else {
        (f as f32).to_bits()
    }
}

/// Round a carrier' \
  '    } else {
        let r = f as f32; if r.is_finite() && (r as f64).abs() > f.abs() { r.to_bits() - 1 } else { r.to_bits() }
    }
}

/// Round a carrier' lib
mutate "to_f32s leaves a signalling NaN signalling" src/interpreter/value.rs \
  '| 0x7fc0_0000 | (((b >> 29) & 0x003f_ffff) as u32)' '| 0x7f80_0000 | (((b >> 29) & 0x007f_ffff) as u32)' lib
mutate "truncate instead of round (encode of f64 values)" src/interpreter/value.rs \
  '(f as f32).to_bits()' \
  '{ let r = f as f32; if r.is_finite() && (r as f64).abs() > f.abs() { r.to_bits() - 1 } else { r.to_bits() } }' lib
mutate "no blocks: encode per element (tag 6)" $W \
  'WireTy::Int("u8") => Some(K_U8),' 'WireTy::Int("u8") if false => Some(K_U8),' lib
mutate "size limit ignored" $W 'Some(n) if n <= limit => Ok(n),' 'Some(n) => Ok(n),' lib
mutate "block kind not checked on decode" $W 'if kind != want {' 'if false {' lib
mutate "u8 range not checked on encode" $W 'K_U8 => out.push(u8::try_from(n).map_err(|_| bad())?),' 'K_U8 => out.push(n as u8),' lib
mutate "NaN canonicalised on decode" $W \
  'K_F32 => Packed::F32(raw.chunks_exact(4).map(|c| f32::from_bits(u32::from_le_bytes(c.try_into().unwrap()))).collect()),' \
  'K_F32 => Packed::F32(raw.chunks_exact(4).map(|c| { let x = f32::from_bits(u32::from_le_bytes(c.try_into().unwrap())); if x.is_nan() { f32::NAN } else { x } }).collect()),' lib
mutate "refused encode leaves a partial block" $W 'r.inspect_err(|_| out.truncate(start))?;' 'r?;' lib
mutate "host: kind not checked" $H 'if k != kind {' 'if false {' host
mutate "host: size limit ignored" $H 'Some(b) if b <= MAX_BLOCK_BYTES => Ok(n),' 'Some(_) => Ok(n),' host
mutate "host: f32 sent as plain Vec" $H 'block_vec!(f32, 3);' '' host

echo "=== result: $([ "$fail" -eq 0 ] && echo PASS || echo FAIL) (wire-blocks)"
[ "$fail" -eq 0 ]
