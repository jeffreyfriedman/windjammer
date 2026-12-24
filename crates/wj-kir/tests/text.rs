//! The text form: print, parse, print is the identity, and constants round-trip by their bits.

mod common;

use wj_kir::ir::*;
use wj_kir::types::Scalar;
use wj_kir::{parse, print, validate};

fn every_fixture() -> Vec<(String, String)> {
    let mut files = common::all_in("valid");
    files.extend(common::all_in("rules"));
    files
}

#[test]
fn text_identity_on_every_fixture() {
    for (rel, text) in every_fixture() {
        let k = parse(&text).unwrap_or_else(|e| panic!("{rel}: {e}"));
        let printed = print(&k);
        assert_eq!(
            printed, text,
            "{rel}: print(parse(text)) differs from the text"
        );
        assert_eq!(
            parse(&printed).as_ref(),
            Ok(&k),
            "{rel}: parse(print(k)) differs from k"
        );
    }
}

fn konst_kernel(consts: &[(Scalar, Lit)]) -> Kernel {
    let stmts = consts
        .iter()
        .enumerate()
        .map(|(i, (s, l))| Stmt::Let {
            dst: Val(i as u32),
            op: Op::Const(*s, *l),
        })
        .collect();
    Kernel {
        name: "konst".into(),
        profile: Profile::Exact,
        group: [1, 1, 1],
        subgroup: None,
        mems: vec![],
        params: vec![],
        body: Region {
            stmts,
            yields: vec![],
        },
    }
}

#[test]
fn text_float_constants_round_trip_by_bits() {
    let consts = [
        (Scalar::F32, Lit::Bits(0x8000_0000)),           // -0.0
        (Scalar::F32, Lit::Bits(0x0000_0000)),           // +0.0
        (Scalar::F32, Lit::Bits(0x7fc0_0001)),           // a NaN with a payload
        (Scalar::F32, Lit::Bits(0xff80_0000)),           // -inf
        (Scalar::F64, Lit::Bits(0x8000_0000_0000_0000)), // -0.0
        (Scalar::F64, Lit::Bits(0x7ff8_0000_0000_0abc)), // a NaN with a payload
        (Scalar::F16, Lit::Bits(0x8000)),                // -0.0
        (Scalar::Bf16, Lit::Bits(0x8000)),               // -0.0
        (Scalar::F16, Lit::Bits(0x0001)),                // the smallest subnormal
    ];
    let k = konst_kernel(&consts);
    validate(&k).expect("valid");
    let text = print(&k);
    for line in [
        "%0 = const f32 0x80000000",
        "%1 = const f32 0x00000000",
        "%2 = const f32 0x7fc00001",
        "%4 = const f64 0x8000000000000000",
        "%6 = const f16 0x8000",
        "%8 = const f16 0x0001",
    ] {
        assert!(
            text.contains(&format!("  {line}\n")),
            "missing `{line}` in:\n{text}"
        );
    }
    let back = parse(&text).expect("parses");
    assert_eq!(back, k);
    // Signed zero is significant: -0.0 and +0.0 stay distinct after the trip.
    let bits = |k: &Kernel, i: usize| match &k.body.stmts[i] {
        Stmt::Let {
            op: Op::Const(_, Lit::Bits(b)),
            ..
        } => *b,
        other => panic!("not a float constant: {other:?}"),
    };
    assert_eq!(
        f32::from_bits(bits(&back, 0) as u32).to_bits(),
        (-0.0f32).to_bits()
    );
    assert_ne!(bits(&back, 0), bits(&back, 1));
    assert_eq!(
        f64::from_bits(bits(&back, 4)).to_bits(),
        (-0.0f64).to_bits()
    );
}

#[test]
fn text_integer_constants_round_trip_at_their_limits() {
    let consts = [
        (Scalar::I64, Lit::Int(i128::from(i64::MIN))),
        (Scalar::U64, Lit::Int(i128::from(u64::MAX))),
        (Scalar::I8, Lit::Int(-128)),
        (Scalar::U32, Lit::Int(0)),
        (Scalar::Bool, Lit::Bool(true)),
    ];
    let k = konst_kernel(&consts);
    validate(&k).expect("valid");
    assert_eq!(parse(&print(&k)), Ok(k));
}

#[test]
fn text_atomics_keep_their_scope_and_ordering() {
    let mut stmts = vec![
        Stmt::Let {
            dst: Val(0),
            op: Op::Const(Scalar::U32, Lit::Int(0)),
        },
        Stmt::Let {
            dst: Val(1),
            op: Op::Const(Scalar::U32, Lit::Int(1)),
        },
    ];
    let mut n = 2;
    for scope in [Scope::Subgroup, Scope::Group, Scope::Device] {
        for order in [Order::Relaxed, Order::AcqRel, Order::SeqCst] {
            let op = Op::Atomic {
                op: AtomicOp::Add,
                order,
                scope,
                mem: MemId(0),
                index: Val(0),
                value: Val(1),
            };
            stmts.push(Stmt::Let { dst: Val(n), op });
            n += 1;
        }
    }
    let k = Kernel {
        name: "atomics".into(),
        profile: Profile::Exact,
        group: [64, 1, 1],
        subgroup: None,
        mems: vec![Mem {
            space: Space::Device,
            elem: Scalar::U32,
            len: 4,
            access: Access::ReadWrite,
        }],
        params: vec![],
        body: Region {
            stmts,
            yields: vec![],
        },
    };
    validate(&k).expect("valid");
    let text = print(&k);
    assert!(
        text.contains("%2 = atomic add relaxed subgroup @0 [%0] %1\n"),
        "{text}"
    );
    assert!(
        text.contains("%10 = atomic add seq_cst device @0 [%0] %1\n"),
        "{text}"
    );
    assert_eq!(parse(&text), Ok(k));
}

/// The parser takes only canonical text, so print(parse(t)) == t can hold for every text it takes.
#[test]
fn text_rejects_non_canonical_text() {
    let good = common::read("valid/saxpy.kir");
    parse(&good).expect("the base text parses");
    let edits: &[(&str, &str)] = &[
        ("  %0 = builtin lane.x\n", "  %0 =  builtin lane.x\n"),
        ("  %0 = builtin lane.x\n", "  %0 = builtin lane.x \n"),
        ("  %0 = builtin lane.x\n", "\t%0 = builtin lane.x\n"),
        ("  %0 = builtin lane.x\n", "   %0 = builtin lane.x\n"),
        ("  %0 = builtin lane.x\n", "  %0 = builtin lane.x\n\n"),
        (
            "  %0 = builtin lane.x\n",
            "  # lane\n  %0 = builtin lane.x\n",
        ),
        ("  %0 = builtin lane.x\n", "  %00 = builtin lane.x\n"),
        ("  %5 = const u32 1024\n", "  %5 = const u32 01024\n"),
        ("  %5 = const u32 1024\n", "  %5 = const u32 +1024\n"),
        ("  %5 = const u32 1024\n", "  %5 = const u32 -0\n"),
        ("  %5 = const u32 1024\n", "  %5 = const f32 0x3f80\n"),
        ("  %5 = const u32 1024\n", "  %5 = const f32 0x3F800000\n"),
        ("group 64 1 1\n", "group 64 1\n"),
        ("mem @1 device", "mem @2 device"),
        ("param $1 u32", "param $2 u32"),
        ("kir 2\n", "kir 1\n"),
        ("  yield\n}\n", "  yield\n}\n\n"),
        ("  yield\n}\n", "  yield\n}"),
        ("  yield\n}\n", "  yield\n}\r\n"),
        ("profile exact", "profile precise"),
    ];
    for (from, to) in edits {
        assert!(good.contains(from), "edit base `{from}` not in the fixture");
        let bad = good.replacen(from, to, 1);
        assert!(
            parse(&bad).is_err(),
            "accepted non-canonical text ({from:?} -> {to:?})"
        );
    }
}

#[test]
fn text_parse_errors_name_the_line() {
    let bad = common::read("valid/saxpy.kir").replacen(
        "  %0 = builtin lane.x\n",
        "  %0 = builtin lane.w\n",
        1,
    );
    let e = parse(&bad).expect_err("rejected");
    assert_eq!(e.line, 10, "{e}");
    assert!(e.to_string().starts_with("kernel text line 10: "), "{e}");
}
