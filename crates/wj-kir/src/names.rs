//! The spelling of every keyword of the text form, in one table per enum, so the printer and the parser cannot
//! disagree.

use crate::ir::*;
use crate::types::{Role, Scalar};

pub(crate) const SPACES: &[(Space, &str)] = &[
    (Space::Device, "device"),
    (Space::Group, "group"),
    (Space::Lane, "lane"),
    (Space::Constant, "constant"),
];

pub(crate) const ACCESSES: &[(Access, &str)] =
    &[(Access::Read, "read"), (Access::ReadWrite, "read_write")];

pub(crate) const SCOPES: &[(Scope, &str)] = &[
    (Scope::Subgroup, "subgroup"),
    (Scope::Group, "group"),
    (Scope::Device, "device"),
];

pub(crate) const ORDERS: &[(Order, &str)] = &[
    (Order::Relaxed, "relaxed"),
    (Order::Acquire, "acquire"),
    (Order::Release, "release"),
    (Order::AcqRel, "acq_rel"),
    (Order::SeqCst, "seq_cst"),
];

pub(crate) const AXES: &[(Axis, &str)] = &[(Axis::X, "x"), (Axis::Y, "y"), (Axis::Z, "z")];

pub(crate) const UNOPS: &[(UnOp, &str)] = &[
    (UnOp::Neg, "neg"),
    (UnOp::Abs, "abs"),
    (UnOp::Sqrt, "sqrt"),
    (UnOp::Floor, "floor"),
    (UnOp::Ceil, "ceil"),
    (UnOp::Trunc, "trunc"),
    (UnOp::RoundEven, "round_even"),
    (UnOp::Not, "not"),
];

pub(crate) const BINOPS: &[(BinOp, &str)] = &[
    (BinOp::Add, "add"),
    (BinOp::Sub, "sub"),
    (BinOp::Mul, "mul"),
    (BinOp::Div, "div"),
    (BinOp::Rem, "rem"),
    (BinOp::Min, "min"),
    (BinOp::Max, "max"),
    (BinOp::Copysign, "copysign"),
    (BinOp::And, "and"),
    (BinOp::Or, "or"),
    (BinOp::Xor, "xor"),
    (BinOp::Shl, "shl"),
    (BinOp::Shr, "shr"),
];

pub(crate) const CMPOPS: &[(CmpOp, &str)] = &[
    (CmpOp::Lt, "lt"),
    (CmpOp::Le, "le"),
    (CmpOp::Gt, "gt"),
    (CmpOp::Ge, "ge"),
    (CmpOp::Eq, "eq"),
    (CmpOp::Ne, "ne"),
];

pub(crate) const ATOMICS: &[(AtomicOp, &str)] = &[
    (AtomicOp::Add, "add"),
    (AtomicOp::Min, "min"),
    (AtomicOp::Max, "max"),
    (AtomicOp::And, "and"),
    (AtomicOp::Or, "or"),
    (AtomicOp::Xor, "xor"),
    (AtomicOp::Exchange, "exchange"),
];

pub(crate) const SG_REDUCES: &[(SgReduce, &str)] = &[
    (SgReduce::Sum, "sum"),
    (SgReduce::Min, "min"),
    (SgReduce::Max, "max"),
    (SgReduce::PrefixSum, "prefix_sum"),
];

pub(crate) const SG_LANES: &[(SgLane, &str)] = &[
    (SgLane::Broadcast, "broadcast"),
    (SgLane::ShuffleXor, "shuffle_xor"),
];

pub(crate) const ROLES: &[(Role, &str)] = &[(Role::A, "a"), (Role::B, "b"), (Role::C, "c")];

/// The scalars without a block parameter.
pub(crate) const PLAIN_SCALARS: &[(Scalar, &str)] = &[
    (Scalar::Bool, "bool"),
    (Scalar::I8, "i8"),
    (Scalar::U8, "u8"),
    (Scalar::I32, "i32"),
    (Scalar::U32, "u32"),
    (Scalar::I64, "i64"),
    (Scalar::U64, "u64"),
    (Scalar::F16, "f16"),
    (Scalar::Bf16, "bf16"),
    (Scalar::F32, "f32"),
    (Scalar::F64, "f64"),
    (Scalar::F8E4M3, "f8e4m3"),
    (Scalar::F8E5M2, "f8e5m2"),
    (Scalar::I4, "i4"),
    (Scalar::U4, "u4"),
];

/// Builds a block format from its block size.
pub(crate) type BlockCtor = fn(u32) -> Scalar;

/// The block formats, as constructors from their block.
pub(crate) const BLOCK_SCALARS: &[(BlockCtor, &str)] = &[
    (Scalar::Q4, "q4"),
    (Scalar::Nf4, "nf4"),
    (Scalar::Q8, "q8"),
    (Scalar::Mxf8, "mxf8"),
    (Scalar::Mxf6, "mxf6"),
    (Scalar::Mxf4, "mxf4"),
    (Scalar::Nvf4, "nvf4"),
];

/// The spelling of `v` in `table`.
pub(crate) fn name<T: PartialEq + Copy>(table: &[(T, &'static str)], v: T) -> &'static str {
    table.iter().find(|(t, _)| *t == v).map_or("?", |(_, n)| n)
}

/// The value spelled `word` in `table`.
pub(crate) fn lookup<T: Copy>(table: &[(T, &'static str)], word: &str) -> Option<T> {
    table.iter().find(|(_, n)| *n == word).map(|(t, _)| *t)
}

/// The spelling of a scalar type.
pub(crate) fn scalar(s: Scalar) -> String {
    match s.block() {
        None => name(PLAIN_SCALARS, s).to_string(),
        Some(b) => {
            let base = BLOCK_SCALARS
                .iter()
                .find(|(make, _)| make(b) == s)
                .map_or("?", |(_, n)| n);
            format!("{base}<{b}>")
        }
    }
}
