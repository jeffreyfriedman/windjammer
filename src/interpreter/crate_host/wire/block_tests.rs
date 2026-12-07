//! W3 (docs/design wj-gpu §4, gates G7/G8): packed wire blocks (tag 13). Failing-first: these were written against the
//! API before `wire.rs` had it. Round trips are compared on BITS, never with `==` on floats.

use super::super::gen::GENERATOR_VERSION;
use super::super::sig::WireTy;
use super::*;
use crate::interpreter::vecbody::f32_carrier;

fn vec_ty(name: &'static str) -> WireTy {
    WireTy::Vec(Box::new(if name == "f32" { WireTy::Float("f32") } else { WireTy::Int(name) }))
}

fn packed_val(p: Packed) -> Value {
    Value::Vec(Rc::new(VecBody::from_packed(p)))
}

fn f32_val(bits: &[u32]) -> Value {
    packed_val(Packed::F32(bits.iter().map(|b| f32::from_bits(*b)).collect()))
}

/// The bits of a decoded `Vec<f32>` value (it must be a packed `F32` body).
fn f32_bits(v: &Value) -> Vec<u32> {
    let Value::Vec(b) = v else { panic!("not a vec") };
    match b.packed() {
        Some(Packed::F32(x)) => x.iter().map(|f| f.to_bits()).collect(),
        other => panic!("expected a packed F32 body, found {other:?}"),
    }
}

fn enc(v: &Value, t: &WireTy) -> Vec<u8> {
    let mut b = Vec::new();
    encode(v, t, &mut b).unwrap();
    b
}

fn ints(v: &Value) -> Vec<i128> {
    v.items().iter().map(|x| match x { Value::Int(n, _) => *n, o => panic!("not an int: {o:?}") }).collect()
}

/// f32 bit patterns every round trip must keep exactly.
const AWKWARD: &[u32] = &[
    0x7fc0_0001, // quiet NaN with a payload
    0xffc1_2345, // negative quiet NaN with a payload
    0x7f80_0001, // signalling NaN
    0xff80_0001, // negative signalling NaN
    0x7fff_ffff, // all payload bits
    0x8000_0000, // -0.0
    0x0000_0000, // +0.0
    0x0000_0001, // smallest subnormal
    0x807f_ffff, // largest negative subnormal
    0x0080_0000, // smallest normal
    0x7f80_0000, // +inf
    0xff80_0000, // -inf
    0x4b80_0000, // 16777216.0 (16777217.0 rounds to it)
    0x3dcc_cccd, // 0.1f32
    0x7f7f_ffff, // f32::MAX
];

#[test]
fn block_layout_is_documented() {
    assert_eq!(enc(&packed_val(Packed::Bytes(vec![1, 2, 3])), &vec_ty("u8")), [13, 1, 3, 0, 0, 0, 1, 2, 3]);
    assert_eq!(enc(&Value::vec(vec![Value::Int(1, IntTy::U32), Value::Int(0x0102_0304, IntTy::U32)]), &vec_ty("u32")), [13, 2, 2, 0, 0, 0, 1, 0, 0, 0, 4, 3, 2, 1]);
    assert_eq!(enc(&f32_val(&[0x3f80_0000]), &vec_ty("f32")), [13, 3, 1, 0, 0, 0, 0, 0, 0x80, 0x3f]);
    assert_eq!(enc(&Value::vec(vec![Value::Int(-2, IntTy::I32)]), &vec_ty("i32")), [13, 4, 1, 0, 0, 0, 0xfe, 0xff, 0xff, 0xff]);
    // the header is 6 bytes whatever the width, and an empty vector is just the header
    assert_eq!(enc(&Value::vec(vec![]), &vec_ty("f32")), [13, 3, 0, 0, 0, 0]);
    // a wider integer Vec is NOT a block: it keeps the plain layout
    assert_eq!(enc(&Value::vec(vec![Value::Int(1, IntTy::I64)]), &vec_ty("i64"))[0], VEC);
}

#[test]
fn block_f32_round_trip_is_bit_exact_for_nan_payloads_negative_zero_and_subnormals() {
    let t = vec_ty("f32");
    let bytes = enc(&f32_val(AWKWARD), &t);
    assert_eq!(bytes.len(), 6 + 4 * AWKWARD.len());
    for (i, b) in AWKWARD.iter().enumerate() {
        assert_eq!(&bytes[6 + 4 * i..10 + 4 * i], &b.to_le_bytes(), "element {i} on the wire");
    }
    let mut s = &bytes[..];
    let back = decode(&mut s, &t).unwrap();
    assert!(s.is_empty());
    assert_eq!(f32_bits(&back), AWKWARD);
    // and again through the second hop (decoded body -> encoded)
    assert_eq!(enc(&back, &t), bytes);
}

#[test]
fn block_f32_from_boxed_values_keeps_the_same_bits() {
    // an unpacked `Vec<Value>` (what a program that built the vector element by element holds)
    let t = vec_ty("f32");
    let boxed = Value::vec(AWKWARD.iter().map(|b| Value::Float(f32_carrier(f32::from_bits(*b)), FloatTy::F32)).collect());
    assert_eq!(enc(&boxed, &t), enc(&f32_val(AWKWARD), &t));
    // a packed f64-carrier body (`Packed::Float`, what push/literals build today) too
    let carrier = packed_val(Packed::Float(AWKWARD.iter().map(|b| f32_carrier(f32::from_bits(*b))).collect(), FloatTy::F32));
    assert_eq!(enc(&carrier, &t), enc(&f32_val(AWKWARD), &t));
}

#[test]
fn block_f32_from_f64_rounds_to_nearest_never_truncates() {
    let t = vec_ty("f32");
    let xs = [0.1f64, 16777217.0, 1.000_000_06, -0.1, 3.4028235677973366e38 /* the overflow tie */, 1e-46 /* underflows to +0 */, -1e-46];
    let boxed = Value::vec(xs.iter().map(|x| Value::Float(*x, FloatTy::F64)).collect());
    let bytes = enc(&boxed, &t);
    for (i, x) in xs.iter().enumerate() {
        let want = (*x as f32).to_bits();
        assert_eq!(&bytes[6 + 4 * i..10 + 4 * i], &want.to_le_bytes(), "{x} must be rounded to nearest");
    }
    // the cases truncation gets wrong
    assert_eq!(u32::from_le_bytes(bytes[6..10].try_into().unwrap()), 0x3dcc_cccd, "0.1 rounds UP to 0x3dcccccd; truncation gives 0x3dcccccc");
    assert_eq!(u32::from_le_bytes(bytes[10..14].try_into().unwrap()), 0x4b80_0000, "16777217.0 is a tie and rounds to even 16777216.0");
}

#[test]
fn block_integer_kinds_round_trip_over_their_whole_range() {
    let all_u8: Vec<u8> = (0..=255).collect();
    let b = enc(&packed_val(Packed::Bytes(all_u8.clone())), &vec_ty("u8"));
    let back = decode(&mut &b[..], &vec_ty("u8")).unwrap();
    assert_eq!(ints(&back), all_u8.iter().map(|x| *x as i128).collect::<Vec<_>>());
    assert!(matches!(&back, Value::Vec(v) if matches!(v.packed(), Some(Packed::Bytes(x)) if *x == all_u8)));

    let u32s = [0i128, 1, 0x8000_0000, u32::MAX as i128];
    let v = Value::vec(u32s.iter().map(|x| Value::Int(*x, IntTy::U32)).collect());
    let back = decode(&mut &enc(&v, &vec_ty("u32"))[..], &vec_ty("u32")).unwrap();
    assert_eq!(ints(&back), u32s);
    assert!(matches!(back.items()[0], Value::Int(_, IntTy::U32)), "elements keep the declared width");

    let i32s = [i32::MIN as i128, -1, 0, i32::MAX as i128];
    let v = Value::vec(i32s.iter().map(|x| Value::Int(*x, IntTy::I32)).collect());
    let back = decode(&mut &enc(&v, &vec_ty("i32"))[..], &vec_ty("i32")).unwrap();
    assert_eq!(ints(&back), i32s);
    assert!(matches!(back.items()[0], Value::Int(_, IntTy::I32)));
}

#[test]
fn block_decode_stays_packed_one_byte_per_u8() {
    let b = enc(&packed_val(Packed::Bytes(vec![7; 1000])), &vec_ty("u8"));
    let back = decode(&mut &b[..], &vec_ty("u8")).unwrap();
    let Value::Vec(body) = &back else { panic!() };
    assert!(matches!(body.packed(), Some(Packed::Bytes(x)) if x.len() == 1000));
    assert!(!body.unpacked_cache_built(), "decoding must not build a Value per element");
    // an untouched packed body encodes without unpacking either
    let _ = enc(&back, &vec_ty("u8"));
    assert!(!body.unpacked_cache_built());
}

#[test]
fn block_integers_out_of_range_fail_encode_and_append_nothing() {
    for (name, ty, bad) in [("u8", IntTy::U8, 256i128), ("u8", IntTy::U8, -1), ("u32", IntTy::U32, -1), ("u32", IntTy::U32, 1 << 32), ("i32", IntTy::I32, 1 << 31), ("i32", IntTy::I32, -(1 << 31) - 1)] {
        let v = Value::vec(vec![Value::Int(1, ty), Value::Int(bad, ty)]);
        let mut out = vec![0xAA];
        let e = encode(&v, &vec_ty(name), &mut out).unwrap_err();
        assert!(e.contains("does not fit"), "{name} {bad}: {e}");
        assert_eq!(out, [0xAA], "a refused block must leave the output as it was");
    }
    // a packed i64 body is range-checked too
    let v = packed_val(Packed::Int(vec![1, 300], IntTy::I64));
    assert!(encode(&v, &vec_ty("u8"), &mut Vec::new()).unwrap_err().contains("does not fit in u8"));
    // an element of the wrong kind is an error, not a coercion
    let v = Value::vec(vec![Value::Int(1, IntTy::Lit)]);
    assert!(encode(&v, &vec_ty("f32"), &mut Vec::new()).is_err());
    let v = Value::vec(vec![Value::Float(1.0, FloatTy::F32)]);
    assert!(encode(&v, &vec_ty("u32"), &mut Vec::new()).is_err());
}

#[test]
fn block_over_the_size_limit_fails_closed_on_encode() {
    let t = vec_ty("f32");
    let v = f32_val(&[0; 5]);
    let mut out = vec![9];
    let e = encode_limited(&v, &t, &mut out, 16).unwrap_err();
    assert!(e.contains("limit"), "{e}");
    assert_eq!(out, [9], "nothing is appended for a refused block");
    assert!(encode_limited(&f32_val(&[0; 4]), &t, &mut Vec::new(), 16).is_ok(), "exactly at the limit is allowed");
    // inside a container the limit still applies
    let r = WireTy::Result(Box::new(t.clone()), Box::new(WireTy::Str));
    assert!(encode_limited(&Value::ok(v), &r, &mut Vec::new(), 16).is_err());
    // the production limit is a sane, finite one
    assert!(MAX_BLOCK_BYTES >= 1 << 28 && MAX_BLOCK_BYTES <= 1 << 32);
}

#[test]
fn block_over_the_size_limit_fails_closed_on_decode_before_allocating() {
    // a header that claims u32::MAX f32s (16 GiB) with no payload: refused as over the limit, not allocated, not "truncated"
    let hostile = [13u8, 3, 0xff, 0xff, 0xff, 0xff];
    let e = decode(&mut &hostile[..], &vec_ty("f32")).unwrap_err();
    assert!(e.contains("limit"), "{e}");
    let hostile = [13u8, 1, 0xff, 0xff, 0xff, 0xff, 1, 2, 3];
    assert!(decode_limited(&mut &hostile[..], &vec_ty("u8"), &|q, id| super::super::handle::value(q, "h", id, None), 1000).unwrap_err().contains("limit"));
    // a well-formed block over a lowered limit is refused; at the limit it is accepted
    let b = enc(&f32_val(&[1, 2, 3]), &vec_ty("f32"));
    let mk = |q: &str, id: u64| super::super::handle::value(q, "h", id, None);
    assert!(decode_limited(&mut &b[..], &vec_ty("f32"), &mk, 11).unwrap_err().contains("limit"));
    assert!(decode_limited(&mut &b[..], &vec_ty("f32"), &mk, 12).is_ok());
}

#[test]
fn block_malformed_input_is_rejected() {
    let t = vec_ty("f32");
    let good = enc(&f32_val(&[1, 2]), &t);
    // every proper prefix of a block is a truncation error, never a short value
    for n in 0..good.len() {
        let e = decode(&mut &good[..n], &t).unwrap_err();
        assert!(e.contains("truncated"), "prefix {n}: {e}");
    }
    // unknown element kinds
    for k in [0u8, 5, 9, 255] {
        let b = [13u8, k, 0, 0, 0, 0];
        assert!(decode(&mut &b[..], &t).unwrap_err().contains("unknown kind"), "kind {k}");
    }
    // a block of another kind than the surface declares
    let u8s = enc(&packed_val(Packed::Bytes(vec![1, 2, 3, 4])), &vec_ty("u8"));
    assert!(decode(&mut &u8s[..], &t).unwrap_err().contains("kind 1 where the surface declares kind 3"));
    assert!(decode(&mut &u8s[..], &vec_ty("u32")).unwrap_err().contains("kind"));
    // a plain Vec where a block is declared, and a block where a plain Vec is declared
    let plain = [6u8, 0, 0, 0, 0];
    assert!(decode(&mut &plain[..], &t).is_err());
    assert!(decode(&mut &plain[..], &vec_ty("u8")).is_err());
    assert!(decode(&mut &u8s[..], &vec_ty("i64")).is_err());
    assert!(decode(&mut &u8s[..], &WireTy::Str).is_err());
    assert!(decode(&mut &u8s[..], &WireTy::Vec(Box::new(WireTy::Bool))).is_err());
    // trailing bytes after a block are left for the caller to see (the block does not swallow them)
    let mut with_tail = good.clone();
    with_tail.push(0xEE);
    let mut s = &with_tail[..];
    decode(&mut s, &t).unwrap();
    assert_eq!(s, [0xEE]);
    // encoding a non-vector for a block type is a type error
    assert!(encode(&Value::str("x"), &t, &mut Vec::new()).unwrap_err().contains("expected Vec<f32>"));
}

#[test]
fn block_works_inside_containers_and_nested_vectors() {
    let ty = WireTy::Result(Box::new(WireTy::Tuple(vec![vec_ty("u8"), WireTy::Option(Box::new(vec_ty("f32")))])), Box::new(WireTy::Str));
    let v = Value::ok(Value::tuple(vec![packed_val(Packed::Bytes(vec![9, 8])), Value::some(f32_val(&[0x7fc0_0001]))]));
    let b = enc(&v, &ty);
    let back = decode(&mut &b[..], &ty).unwrap();
    assert_eq!(enc(&back, &ty), b);

    let nested = WireTy::Vec(Box::new(vec_ty("u8")));
    let v = Value::vec(vec![packed_val(Packed::Bytes(vec![1])), packed_val(Packed::Bytes(vec![]))]);
    let b = enc(&v, &nested);
    assert_eq!(b, [6, 2, 0, 0, 0, 13, 1, 1, 0, 0, 0, 1, 13, 1, 0, 0, 0, 0]);
    assert_eq!(decode(&mut &b[..], &nested).unwrap().items().len(), 2);
}

#[test]
fn block_host_runtime_agrees_with_the_interpreter_constants() {
    // the host is generated Rust text; its tag and kind numbers must be the ones above
    let rt = super::super::gen::host_source("k", &[]);
    assert!(GENERATOR_VERSION >= 3, "the wire layout changed: the host cache key must change with it");
    assert!(rt.contains(&format!("tag(i, {BLOCK}, \"block\")")), "host block tag");
    assert!(rt.contains(&format!("o.push({BLOCK});")), "host block tag on encode");
    assert!(rt.contains(&format!("u8, {K_U8};")), "u8 kind");
    assert!(rt.contains(&format!("u32, {K_U32};")), "u32 kind");
    assert!(rt.contains(&format!("i32, {K_I32};")), "i32 kind");
    assert!(rt.contains(&format!("block_vec!(f32, {K_F32});")), "f32 kind");
    assert!(rt.contains(&format!("const MAX_BLOCK_BYTES: usize = {};", "1 << 30")) && MAX_BLOCK_BYTES == 1 << 30, "the same limit on both sides");
    assert!(rt.contains("fn enc_vec") && rt.contains("fn dec_vec"), "the Wire trait carries the packed Vec hooks");
    assert!(rt.contains("T::enc_vec(self, o)") && rt.contains("T::dec_vec(i)"), "Vec<T> goes through the hooks");
}

/// Writes the generated host source (plus the host-side block tests) to `$WJ_DUMP_HOST`, for `VERIFY-wire-blocks.sh` to
/// compile with `rustc --test`. A plain test run (variable unset) skips it.
#[test]
#[ignore = "run by VERIFY-wire-blocks.sh with WJ_DUMP_HOST=<path>"]
fn block_dump_host_for_rustc() {
    let Ok(path) = std::env::var("WJ_DUMP_HOST") else { return };
    let src = super::super::gen::host_source("k", &[]) + include_str!("host_block_tests.in");
    std::fs::write(path, src).unwrap();
}
