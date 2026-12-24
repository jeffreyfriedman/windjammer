//! Scalar type tags, value types and the conversion table.
//!
//! Every scalar of the kernel language's type table is here as a tag. This crate does no arithmetic on them: it
//! only knows their width, which class they belong to (integer, float, storage-only) and which conversions between
//! them are exact. Bit-exact arithmetic on the narrow floats belongs to the CPU reference evaluator.

/// A scalar type tag.
///
/// The block formats carry their block size `B` (elements per scale). Storage-only types (the 8-bit floats, the
/// packed 4-bit integers and every block format) can be loaded, stored, converted and used as matrix operands, but
/// never as operands of elementwise arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scalar {
    Bool,
    I8,
    U8,
    I32,
    U32,
    I64,
    U64,
    F16,
    Bf16,
    F32,
    F64,
    F8E4M3,
    F8E5M2,
    I4,
    U4,
    /// Symmetric 4-bit codes, one `f16` scale per block of `B`.
    Q4(u32),
    /// 4-bit normal-float codes, one `f16` scale per block of `B`.
    Nf4(u32),
    /// 8-bit codes, one scale per block of `B`.
    Q8(u32),
    /// Block-scaled 8-bit float elements, one power-of-two scale per block (the block is always 32).
    Mxf8(u32),
    /// Block-scaled 6-bit float elements (block 32).
    Mxf6(u32),
    /// Block-scaled 4-bit float elements (block 32).
    Mxf4(u32),
    /// Block-scaled 4-bit float elements with an 8-bit float scale (block 16).
    Nvf4(u32),
}

/// What a scalar can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Bool,
    SignedInt,
    UnsignedInt,
    Float,
    /// Load, store, convert and matrix operands only.
    Storage,
}

impl Scalar {
    /// The class of the type.
    pub fn class(self) -> Class {
        use Scalar::*;
        match self {
            Bool => Class::Bool,
            I8 | I32 | I64 => Class::SignedInt,
            U8 | U32 | U64 => Class::UnsignedInt,
            F16 | Bf16 | F32 | F64 => Class::Float,
            F8E4M3 | F8E5M2 | I4 | U4 | Q4(_) | Nf4(_) | Q8(_) | Mxf8(_) | Mxf6(_) | Mxf4(_)
            | Nvf4(_) => Class::Storage,
        }
    }

    pub fn is_int(self) -> bool {
        matches!(self.class(), Class::SignedInt | Class::UnsignedInt)
    }

    pub fn is_float(self) -> bool {
        self.class() == Class::Float
    }

    pub fn is_storage(self) -> bool {
        self.class() == Class::Storage
    }

    /// An arithmetic scalar: an integer or a float (not `bool`, not storage-only).
    pub fn is_arith(self) -> bool {
        self.is_int() || self.is_float()
    }

    /// A block format (a type with a per-block scale).
    pub fn block(self) -> Option<u32> {
        use Scalar::*;
        match self {
            Q4(b) | Nf4(b) | Q8(b) | Mxf8(b) | Mxf6(b) | Mxf4(b) | Nvf4(b) => Some(b),
            _ => None,
        }
    }

    /// The block size a block format must have, if it is fixed by the format.
    pub fn fixed_block(self) -> Option<u32> {
        use Scalar::*;
        match self {
            Mxf8(_) | Mxf6(_) | Mxf4(_) => Some(32),
            Nvf4(_) => Some(16),
            _ => None,
        }
    }

    /// Bits per element (block formats: the element code only; the scales are not counted).
    pub fn bits(self) -> u32 {
        use Scalar::*;
        match self {
            Bool | I8 | U8 | F8E4M3 | F8E5M2 | Q8(_) | Mxf8(_) => 8,
            I32 | U32 | F32 => 32,
            I64 | U64 | F64 => 64,
            F16 | Bf16 => 16,
            Mxf6(_) => 6,
            I4 | U4 | Q4(_) | Nf4(_) | Mxf4(_) | Nvf4(_) => 4,
        }
    }

    /// For the floats and the 8-bit floats: (exponent bits, significand bits without the implicit bit).
    fn float_format(self) -> Option<(u32, u32)> {
        use Scalar::*;
        match self {
            F64 => Some((11, 52)),
            F32 => Some((8, 23)),
            F16 => Some((5, 10)),
            Bf16 => Some((8, 7)),
            F8E4M3 => Some((4, 3)),
            F8E5M2 => Some((5, 2)),
            _ => None,
        }
    }

    /// For the integers (and the packed 4-bit integers): (signed, magnitude bits).
    fn int_format(self) -> Option<(bool, u32)> {
        use Scalar::*;
        match self {
            I8 => Some((true, 7)),
            U8 => Some((false, 8)),
            I32 => Some((true, 31)),
            U32 => Some((false, 32)),
            I64 => Some((true, 63)),
            U64 => Some((false, 64)),
            I4 => Some((true, 3)),
            U4 => Some((false, 4)),
            _ => None,
        }
    }

    /// The inclusive range of an integer constant of this type.
    pub fn int_range(self) -> Option<(i128, i128)> {
        let (signed, mag) = self.int_format()?;
        if signed {
            Some((-(1i128 << mag), (1i128 << mag) - 1))
        } else {
            Some((0, (1i128 << mag) - 1))
        }
    }
}

/// Is the float format `to` a superset of `from` (every value of `from` is a value of `to`)?
///
/// It is when `to` has at least as many significand bits and its normal and subnormal ranges cover `from`'s. Both
/// are IEEE-style binary formats with a bias of `2^(e-1) - 1`; the 8-bit float `f8e4m3` reuses the top exponent for
/// finite values, which only widens its range by one binade and is covered by the extra-exponent-bit cases below.
fn float_covers(to: (u32, u32), from: (u32, u32)) -> bool {
    let (te, tm) = to;
    let (fe, fm) = from;
    if tm < fm {
        return false;
    }
    if te > fe {
        return true;
    }
    // Same exponent width: the subnormals of `from` need the same or more significand bits, already checked.
    te == fe
}

/// How a conversion relates its source and target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvKind {
    /// Every source value is a target value: no rounding may be named.
    Exact,
    /// Some source value is not a target value: a rounding must be named.
    Narrowing,
    /// Not a conversion the IR has (bool, or a storage-only type on a side other than `f16`/`f32`).
    Refused,
}

/// Classify `from -> to`. Storage-only types convert only to and from `f16` and `f32`; integers convert between
/// themselves and to and from floats; `bool` converts to nothing.
pub fn conversion(from: Scalar, to: Scalar) -> ConvKind {
    use ConvKind::*;
    if from == Scalar::Bool || to == Scalar::Bool {
        return Refused;
    }
    if from.is_storage() || to.is_storage() {
        let other = if from.is_storage() { to } else { from };
        if !matches!(other, Scalar::F16 | Scalar::F32) || (from.is_storage() && to.is_storage()) {
            return Refused;
        }
        // Into a storage type: always a narrowing. Out of one: the 8-bit floats and the packed integers widen
        // exactly into f16 and f32; a block format multiplies by its scale, which needs a named rounding.
        if to.is_storage() {
            return Narrowing;
        }
        return if from.block().is_some() {
            Narrowing
        } else {
            exact_if(storage_widens(from, to))
        };
    }
    if from == to {
        return Exact;
    }
    match (
        from.float_format(),
        to.float_format(),
        from.int_format(),
        to.int_format(),
    ) {
        (Some(f), Some(t), _, _) => exact_if(float_covers(t, f)),
        // An integer widens exactly into a float whose significand (with its implicit bit) holds every magnitude.
        (None, Some((_, tm)), Some((_, mag)), _) => exact_if(mag <= tm + 1),
        (Some(_), None, _, Some(_)) => Narrowing,
        (None, None, Some((fs, fm)), Some((ts, tm))) => {
            // Integer to integer: exact when the target holds the whole source range (a signed source never fits an
            // unsigned target).
            exact_if(!(fs && !ts) && tm >= fm)
        }
        _ => Refused,
    }
}

fn exact_if(b: bool) -> ConvKind {
    if b {
        ConvKind::Exact
    } else {
        ConvKind::Narrowing
    }
}

/// The 8-bit floats and the packed 4-bit integers into `f16`/`f32`.
fn storage_widens(from: Scalar, to: Scalar) -> bool {
    match (from.float_format(), from.int_format(), to.float_format()) {
        (Some(f), _, Some(t)) => float_covers(t, f),
        (None, Some((_, mag)), Some((_, tm))) => mag <= tm + 1,
        _ => false,
    }
}

/// The role of a matrix fragment in `mma`: `a` is `M x K`, `b` is `K x N`, `c` (the accumulator) is `M x N`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    A,
    B,
    C,
}

/// A matrix fragment type: its role, element type and shape (`rows x cols`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Frag {
    pub role: Role,
    pub elem: Scalar,
    pub rows: u32,
    pub cols: u32,
}

/// The type of an SSA value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Scalar(Scalar),
    Frag(Frag),
}

impl Ty {
    pub fn scalar(self) -> Option<Scalar> {
        match self {
            Ty::Scalar(s) => Some(s),
            Ty::Frag(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConvKind::*;
    use Scalar::*;

    #[test]
    fn conversion_table_spot_checks() {
        assert_eq!(conversion(F16, F32), Exact);
        assert_eq!(conversion(F32, F16), Narrowing);
        assert_eq!(conversion(Bf16, F32), Exact);
        assert_eq!(conversion(F16, Bf16), Narrowing);
        assert_eq!(conversion(Bf16, F16), Narrowing);
        assert_eq!(conversion(F32, F64), Exact);
        assert_eq!(conversion(F8E4M3, F16), Exact);
        assert_eq!(conversion(F8E5M2, F16), Exact);
        assert_eq!(conversion(F16, F8E4M3), Narrowing);
        assert_eq!(conversion(F8E4M3, F64), Refused);
        assert_eq!(conversion(I4, F16), Exact);
        assert_eq!(conversion(Q4(32), F32), Narrowing);
        assert_eq!(conversion(Q4(32), I32), Refused);
        assert_eq!(conversion(I8, F16), Exact);
        assert_eq!(conversion(I32, F32), Narrowing);
        assert_eq!(conversion(I32, F64), Exact);
        assert_eq!(conversion(U32, F64), Exact);
        assert_eq!(conversion(I64, F64), Narrowing);
        assert_eq!(conversion(F32, I32), Narrowing);
        assert_eq!(conversion(U8, I32), Exact);
        assert_eq!(conversion(I8, U32), Narrowing);
        assert_eq!(conversion(U32, I32), Narrowing);
        assert_eq!(conversion(I32, I64), Exact);
        assert_eq!(conversion(Bool, I32), Refused);
    }
}
