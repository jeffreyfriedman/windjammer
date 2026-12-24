//! `validate`: the one gate a kernel passes before anything lowers, prints for a device or evaluates it.
//!
//! It trusts nothing: every header field is within its cap, every value is defined once and in order and is used only
//! in its scope, every operand has the type its operation needs, every memory access names a binding it may use,
//! every atomic and fence has an ordering and a scope that fit, every constant index is in bounds, and every precision
//! change is visible as a conversion with a named rounding. It never panics, whatever the input.
//!
//! Each failure names one [`Rule`]. Every check goes through `ensure(Rule::X, ...)`, so each rule is one switch that
//! the mutation script (`scripts/verify-kir-mutations.sh`) turns off in turn; a value the code needs after a failed
//! check (a binding that does not exist, say) falls back to a neutral stand-in, so even a disabled check cannot panic.

use std::fmt;

use crate::ir::*;
use crate::types::{conversion, ConvKind, Frag, Role, Scalar, Ty};

/// Lanes in one group, all axes together.
pub const MAX_GROUP_LANES: u64 = 1024;
/// Memory bindings per kernel.
pub const MAX_MEMS: usize = 16;
/// Launch parameters per kernel.
pub const MAX_PARAMS: usize = 16;
/// Elements in one binding.
pub const MAX_MEM_LEN: u32 = 1 << 28;
/// Bytes of group memory, all group bindings together (the portable minimum across the device APIs).
pub const MAX_GROUP_BYTES: u64 = 16 * 1024;
/// Bytes of lane memory, all lane bindings together.
pub const MAX_LANE_BYTES: u64 = 1024;
/// Regions nested inside one another, the body included.
pub const MAX_DEPTH: usize = 8;
/// The largest block of a block format, and of a split-accumulation chunk.
pub const MAX_BLOCK: u32 = 1024;

macro_rules! rules {
    ($($(#[$doc:meta])* $variant:ident = $name:literal,)*) => {
        /// A `validate` rule. Its name is the reason a rejected kernel gives.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Rule {
            $($(#[$doc])* $variant,)*
        }

        impl Rule {
            /// Every rule.
            pub const ALL: &'static [Rule] = &[$(Rule::$variant,)*];

            /// The stable name of the rule (kebab case).
            pub fn name(self) -> &'static str {
                match self {
                    $(Rule::$variant => $name,)*
                }
            }

            /// The rule of a name.
            pub fn from_name(name: &str) -> Option<Rule> {
                Rule::ALL.iter().copied().find(|r| r.name() == name)
            }
        }
    };
}

rules! {
    /// The kernel name is an identifier of at most 64 bytes.
    KernelName = "kernel-name",
    /// Every group axis is at least 1 and the group has at most `MAX_GROUP_LANES` lanes.
    GroupSize = "group-size",
    /// A required subgroup width is a power of two from 4 to 128.
    SubgroupSize = "subgroup-size",
    /// At most `MAX_MEMS` memory bindings and `MAX_PARAMS` parameters.
    TooManyBindings = "too-many-bindings",
    /// Every binding has 1 to `MAX_MEM_LEN` elements; group and lane memory fit their byte caps.
    MemSize = "mem-size",
    /// Memory never holds `bool` (no device API stores it).
    MemType = "mem-type",
    /// Regions nest at most `MAX_DEPTH` deep.
    NestingDepth = "nesting-depth",
    /// The definitions are `%0, %1, ...` in text order.
    ValueNumbering = "value-numbering",
    /// An operand is defined earlier, in this region or one that encloses it.
    OperandUndefined = "operand-undefined",
    /// A memory reference names a binding.
    NoSuchMemory = "no-such-memory",
    /// A parameter reference names a parameter.
    NoSuchParam = "no-such-param",
    /// Every operand has the type its operation needs.
    OperandType = "operand-type",
    /// A storage-only type is never an arithmetic operand or a parameter.
    StorageArithmetic = "storage-arithmetic",
    /// A constant's literal fits its type: `true`/`false` for `bool`, an in-range integer for an integer, the bit
    /// pattern of a float for a float; storage-only types have no constants.
    ConstBits = "const-bits",
    /// A block format's block is a power of two from 8 to `MAX_BLOCK` (MX formats 32, NV 16), and a binding of a block
    /// format holds whole blocks.
    BlockSize = "block-size",
    /// A memory index or fragment stride is `u32`.
    IndexType = "index-type",
    /// A conversion that can lose information names its rounding.
    NarrowingNeedsRounding = "narrowing-needs-rounding",
    /// A conversion that cannot lose information names none.
    ExactConversionHasRounding = "exact-conversion-has-rounding",
    /// The named rounding fits: `wrap` only between integers, a float rounding never between integers, `stochastic`
    /// never into an integer type (`i4` and `u4` included).
    ConversionMode = "conversion-mode",
    /// A storage-only type converts only to or from `f16` or `f32`.
    StorageConversion = "storage-conversion",
    /// Constant memory is read-only; group and lane memory are read-write.
    MemAccess = "mem-access",
    /// No write to a read-only binding.
    StoreToReadonly = "store-to-readonly",
    /// A constant index is inside its binding.
    IndexOutOfBounds = "index-out-of-bounds",
    /// Atomics act on device or group memory only.
    AtomicSpace = "atomic-space",
    /// Atomics act on `i32`, `u32`, `i64` or `u64` only.
    AtomicType = "atomic-type",
    /// An atomic load is never `release`/`acq_rel`, an atomic store never `acquire`/`acq_rel`, a fence never
    /// `relaxed`.
    Ordering = "ordering",
    /// A barrier is never device-wide; an atomic on group memory has at most group scope.
    Scope = "scope",
    /// A barrier is reached by every lane of its group: no enclosing `if` or `loop` depends on a per-lane value.
    BarrierDivergent = "barrier-divergent",
    /// A subgroup operation is reached by every lane of its group, as a barrier is.
    SubgroupDivergent = "subgroup-divergent",
    /// A fragment load, fill, store or `mma` is reached by every lane of its group, as a barrier is.
    FragmentDivergent = "fragment-divergent",
    /// A loop's step is at least 1.
    LoopStep = "loop-step",
    /// Every region yields as many values, of the types, as its `if` or `loop` defines; the body yields none.
    YieldMismatch = "yield-mismatch",
    /// `mma` shapes chain: `a` is `M x K`, `b` is `K x N`, `c` is `M x N`.
    MmaShape = "mma-shape",
    /// `mma` takes an `a`, a `b` and a `c` fragment, in that order.
    FragRole = "frag-role",
    /// A fragment's element fits its role (`a`/`b`: f16, bf16, the 8-bit floats, i8, u8; `c`: f16, f32, i32), `mma`
    /// accumulates in a type its inputs allow, and a fragment loads from or stores to memory of its element type.
    FragType = "frag-type",
    /// A fragment dimension is 8, 16 or 32.
    FragShape = "frag-shape",
    /// A split-accumulation chunk is a power of two from 8 to `MAX_BLOCK`.
    ProfileChunk = "profile-chunk",
    /// Float `mma` needs a profile that permits it: never `exact` or `int-exact`; an `f16` accumulator only under
    /// `mma_f16acc` or `fast`. Integer `mma` is exact under every profile.
    ProfileMma = "profile-mma",
    /// A float subgroup reduction has no fixed order, so it is never in an `exact` or `int-exact` kernel. Integer
    /// reductions are exact under every profile.
    ProfileReduction = "profile-reduction",
    /// A fault code is not 0 (0 means no fault).
    FaultCode = "fault-code",
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Why a kernel was rejected: the rule, and where (0 is the header, `n` the `n`th statement in text order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub rule: Rule,
    pub at: usize,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.at == 0 {
            write!(f, "invalid kernel ({}) in the header", self.rule)
        } else {
            write!(f, "invalid kernel ({}) at statement {}", self.rule, self.at)
        }
    }
}

impl std::error::Error for Invalid {}

/// Check `k` against every rule.
pub fn validate(k: &Kernel) -> Result<(), Invalid> {
    let mut v = Validator {
        k,
        defs: Vec::new(),
        depth: 0,
        divergent: 0,
        at: 0,
    };
    let r = v.kernel();
    r.map_err(|rule| Invalid { rule, at: v.at })
}

type R<T = ()> = Result<T, Rule>;

fn ensure(rule: Rule, ok: bool) -> R {
    if ok {
        Ok(())
    } else {
        Err(rule)
    }
}

// Neutral stand-ins for a value whose check failed (reached only when a check is disabled).
const STAND_IN_TY: Ty = Ty::Scalar(Scalar::U32);
const STAND_IN_MEM: Mem = Mem {
    space: Space::Device,
    elem: Scalar::U32,
    len: MAX_MEM_LEN,
    access: Access::ReadWrite,
};
const STAND_IN_FRAG: Frag = Frag {
    role: Role::C,
    elem: Scalar::F32,
    rows: 16,
    cols: 16,
};

struct Def {
    ty: Ty,
    /// The same in every lane of a group.
    uniform: bool,
    /// An integer constant's value.
    konst: Option<i128>,
    visible: bool,
}

struct Validator<'k> {
    k: &'k Kernel,
    defs: Vec<Def>,
    depth: usize,
    /// Enclosing `if`s and `loop`s whose condition or bounds may differ between lanes.
    divergent: usize,
    at: usize,
}

impl Validator<'_> {
    fn kernel(&mut self) -> R {
        self.header()?;
        let k = self.k;
        self.region(&k.body, Some(&[]), &mut Vec::new())?;
        Ok(())
    }

    fn header(&mut self) -> R {
        let k = self.k;
        let name_ok = k.name.len() <= 64
            && k.name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && k.name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        ensure(Rule::KernelName, name_ok)?;
        let [x, y, z] = k.group;
        let lanes = u64::from(x) * u64::from(y) * u64::from(z);
        ensure(
            Rule::GroupSize,
            x >= 1 && y >= 1 && z >= 1 && lanes <= MAX_GROUP_LANES,
        )?;
        if let Some(n) = k.subgroup {
            ensure(
                Rule::SubgroupSize,
                n.is_power_of_two() && (4..=128).contains(&n),
            )?;
        }
        if let Profile::MmaF16Acc { chunk } = k.profile {
            ensure(
                Rule::ProfileChunk,
                chunk.is_power_of_two() && (8..=MAX_BLOCK).contains(&chunk),
            )?;
        }
        ensure(
            Rule::TooManyBindings,
            k.mems.len() <= MAX_MEMS && k.params.len() <= MAX_PARAMS,
        )?;
        let (mut group_bytes, mut lane_bytes) = (0u64, 0u64);
        for m in &k.mems {
            self.scalar_ok(m.elem)?;
            ensure(Rule::MemType, m.elem != Scalar::Bool)?;
            if let Some(b) = m.elem.block() {
                ensure(Rule::BlockSize, m.len.checked_rem(b) == Some(0))?;
            }
            ensure(Rule::MemSize, (1..=MAX_MEM_LEN).contains(&m.len))?;
            let bytes = (u64::from(m.len) * u64::from(m.elem.bits())).div_ceil(8);
            match m.space {
                Space::Group => group_bytes += bytes,
                Space::Lane => lane_bytes += bytes,
                Space::Device | Space::Constant => {}
            }
            let access_ok = match m.space {
                Space::Constant => m.access == Access::Read,
                Space::Group | Space::Lane => m.access == Access::ReadWrite,
                Space::Device => true,
            };
            ensure(Rule::MemAccess, access_ok)?;
        }
        ensure(
            Rule::MemSize,
            group_bytes <= MAX_GROUP_BYTES && lane_bytes <= MAX_LANE_BYTES,
        )?;
        for p in &k.params {
            self.scalar_ok(*p)?;
            ensure(Rule::StorageArithmetic, !p.is_storage())?;
        }
        Ok(())
    }

    /// A type mention: a block format has a valid block.
    fn scalar_ok(&self, s: Scalar) -> R {
        if let Some(b) = s.block() {
            let ok = match s.fixed_block() {
                Some(fixed) => b == fixed,
                None => b.is_power_of_two() && (8..=MAX_BLOCK).contains(&b),
            };
            ensure(Rule::BlockSize, ok)?;
        }
        Ok(())
    }

    /// Walk a region. `expect` is the yield types it must have (`None`: take them from its yields, for a `then`).
    /// `uniform` receives, per yield, whether it is the same in every lane.
    fn region(&mut self, r: &Region, expect: Option<&[Ty]>, uniform: &mut Vec<bool>) -> R<Vec<Ty>> {
        self.depth += 1;
        ensure(Rule::NestingDepth, self.depth <= MAX_DEPTH)?;
        let start = self.defs.len();
        for s in &r.stmts {
            self.stmt(s)?;
        }
        let mut tys = Vec::with_capacity(r.yields.len());
        for y in &r.yields {
            tys.push(self.ty(*y)?);
            uniform.push(self.uniform(*y));
        }
        if let Some(expect) = expect {
            ensure(Rule::YieldMismatch, tys == expect)?;
        }
        self.hide(start);
        self.depth -= 1;
        Ok(tys)
    }

    fn hide(&mut self, from: usize) {
        for d in self.defs.iter_mut().skip(from) {
            d.visible = false;
        }
    }

    fn define(&mut self, dst: Val, ty: Ty, uniform: bool, konst: Option<i128>, visible: bool) -> R {
        ensure(Rule::ValueNumbering, dst.0 as usize == self.defs.len())?;
        self.defs.push(Def {
            ty,
            uniform,
            konst,
            visible,
        });
        Ok(())
    }

    fn ty(&self, v: Val) -> R<Ty> {
        let d = self.defs.get(v.0 as usize).filter(|d| d.visible);
        ensure(Rule::OperandUndefined, d.is_some())?;
        Ok(d.map_or(STAND_IN_TY, |d| d.ty))
    }

    fn uniform(&self, v: Val) -> bool {
        self.defs.get(v.0 as usize).is_some_and(|d| d.uniform)
    }

    fn konst(&self, v: Val) -> Option<i128> {
        self.defs.get(v.0 as usize).and_then(|d| d.konst)
    }

    fn scalar(&self, v: Val) -> R<Scalar> {
        let t = self.ty(v)?;
        ensure(Rule::OperandType, t.scalar().is_some())?;
        Ok(t.scalar().unwrap_or(Scalar::U32))
    }

    /// An arithmetic operand: a scalar that is not storage-only.
    fn arith(&self, v: Val) -> R<Scalar> {
        let s = self.scalar(v)?;
        ensure(Rule::StorageArithmetic, !s.is_storage())?;
        Ok(s)
    }

    fn frag(&self, v: Val) -> R<Frag> {
        let f = match self.ty(v)? {
            Ty::Frag(f) => Some(f),
            Ty::Scalar(_) => None,
        };
        ensure(Rule::OperandType, f.is_some())?;
        Ok(f.unwrap_or(STAND_IN_FRAG))
    }

    fn mem(&self, id: MemId) -> R<Mem> {
        let m = self.k.mems.get(id.0 as usize).copied();
        ensure(Rule::NoSuchMemory, m.is_some())?;
        Ok(m.unwrap_or(STAND_IN_MEM))
    }

    fn writable(&self, m: Mem) -> R {
        ensure(Rule::StoreToReadonly, m.access == Access::ReadWrite)
    }

    fn index_ty(&self, v: Val) -> R {
        let t = self.ty(v)?;
        ensure(Rule::IndexType, t == Ty::Scalar(Scalar::U32))
    }

    fn index(&self, v: Val, m: Mem) -> R {
        self.index_ty(v)?;
        if let Some(c) = self.konst(v) {
            ensure(Rule::IndexOutOfBounds, (0..i128::from(m.len)).contains(&c))?;
        }
        Ok(())
    }

    fn atomic_mem(&self, id: MemId, scope: Scope) -> R<Mem> {
        let m = self.mem(id)?;
        ensure(
            Rule::AtomicSpace,
            matches!(m.space, Space::Device | Space::Group),
        )?;
        ensure(
            Rule::AtomicType,
            matches!(
                m.elem,
                Scalar::I32 | Scalar::U32 | Scalar::I64 | Scalar::U64
            ),
        )?;
        ensure(
            Rule::Scope,
            m.space == Space::Device || scope <= Scope::Group,
        )?;
        Ok(m)
    }

    fn frag_ok(&self, f: Frag) -> R {
        self.scalar_ok(f.elem)?;
        let dim = |d: u32| matches!(d, 8 | 16 | 32);
        ensure(Rule::FragShape, dim(f.rows) && dim(f.cols))?;
        use Scalar::*;
        let elem_ok = match f.role {
            Role::A | Role::B => matches!(f.elem, F16 | Bf16 | F8E4M3 | F8E5M2 | I8 | U8),
            Role::C => matches!(f.elem, F16 | F32 | I32),
        };
        ensure(Rule::FragType, elem_ok)
    }

    fn stmt(&mut self, s: &Stmt) -> R {
        self.at += 1;
        match s {
            Stmt::Let { dst, op } => {
                let (ty, uniform, konst) = self.op(op)?;
                self.define(*dst, ty, uniform, konst, true)?;
            }
            Stmt::Store { mem, index, value } => {
                let m = self.mem(*mem)?;
                self.writable(m)?;
                self.index(*index, m)?;
                let t = self.scalar(*value)?;
                ensure(Rule::OperandType, t == m.elem)?;
            }
            Stmt::AtomicStore {
                order,
                scope,
                mem,
                index,
                value,
            } => {
                let m = self.atomic_mem(*mem, *scope)?;
                ensure(
                    Rule::Ordering,
                    !matches!(order, Order::Acquire | Order::AcqRel),
                )?;
                self.writable(m)?;
                self.index(*index, m)?;
                let t = self.scalar(*value)?;
                ensure(Rule::OperandType, t == m.elem)?;
            }
            Stmt::FragStore {
                mem,
                index,
                stride,
                frag,
            } => {
                let m = self.mem(*mem)?;
                self.writable(m)?;
                self.index(*index, m)?;
                self.index_ty(*stride)?;
                let f = self.frag(*frag)?;
                ensure(Rule::FragType, f.elem == m.elem)?;
                ensure(Rule::FragmentDivergent, self.divergent == 0)?;
            }
            Stmt::Barrier(scope) => {
                ensure(Rule::Scope, *scope != Scope::Device)?;
                ensure(Rule::BarrierDivergent, self.divergent == 0)?;
            }
            Stmt::Fence { order, .. } => {
                ensure(Rule::Ordering, *order != Order::Relaxed)?;
            }
            Stmt::Fault { code, cond } => {
                ensure(Rule::FaultCode, *code != 0)?;
                let t = self.ty(*cond)?;
                ensure(Rule::OperandType, t == Ty::Scalar(Scalar::Bool))?;
            }
            Stmt::If {
                results,
                cond,
                then_region,
                else_region,
            } => {
                let t = self.ty(*cond)?;
                ensure(Rule::OperandType, t == Ty::Scalar(Scalar::Bool))?;
                let cond_uniform = self.uniform(*cond);
                let first = self.defs.len();
                for r in results {
                    self.define(*r, STAND_IN_TY, false, None, false)?;
                }
                let diverges = usize::from(!cond_uniform);
                self.divergent += diverges;
                let mut then_uniform = Vec::new();
                let tys = self.region(then_region, None, &mut then_uniform)?;
                ensure(Rule::YieldMismatch, tys.len() == results.len())?;
                let mut else_uniform = Vec::new();
                self.region(else_region, Some(&tys), &mut else_uniform)?;
                self.divergent -= diverges;
                for (i, d) in self
                    .defs
                    .iter_mut()
                    .skip(first)
                    .take(results.len())
                    .enumerate()
                {
                    d.ty = tys.get(i).copied().unwrap_or(STAND_IN_TY);
                    d.uniform = cond_uniform
                        && then_uniform.get(i).copied().unwrap_or(false)
                        && else_uniform.get(i).copied().unwrap_or(false);
                    d.visible = true;
                }
            }
            Stmt::Loop {
                results,
                var,
                lo,
                hi,
                step,
                carries,
                body,
            } => {
                let lt = self.scalar(*lo)?;
                let ht = self.scalar(*hi)?;
                ensure(Rule::OperandType, lt == ht && lt.is_int())?;
                ensure(Rule::LoopStep, *step >= 1)?;
                let mut inits = Vec::with_capacity(carries.len());
                for c in carries {
                    inits.push(self.ty(c.init)?);
                }
                ensure(Rule::YieldMismatch, results.len() == carries.len())?;
                let first = self.defs.len();
                for (i, r) in results.iter().enumerate() {
                    self.define(
                        *r,
                        inits.get(i).copied().unwrap_or(STAND_IN_TY),
                        false,
                        None,
                        false,
                    )?;
                }
                let inner = self.defs.len();
                let bounds_uniform = self.uniform(*lo) && self.uniform(*hi);
                self.define(*var, Ty::Scalar(lt), bounds_uniform, None, true)?;
                for (c, t) in carries.iter().zip(&inits) {
                    self.define(c.param, *t, false, None, true)?;
                }
                let diverges = usize::from(!bounds_uniform);
                self.divergent += diverges;
                self.region(body, Some(&inits), &mut Vec::new())?;
                self.divergent -= diverges;
                self.hide(inner);
                for d in self.defs.iter_mut().skip(first).take(results.len()) {
                    d.visible = true;
                }
            }
        }
        Ok(())
    }

    /// Check an operation; return its type, whether it is uniform and its integer constant value.
    fn op(&self, op: &Op) -> R<(Ty, bool, Option<i128>)> {
        use Scalar::*;
        let scalar = Ty::Scalar;
        Ok(match *op {
            Op::Const(s, lit) => {
                self.scalar_ok(s)?;
                let ok = match lit {
                    Lit::Bool(_) => s == Bool,
                    Lit::Int(i) => {
                        s.is_int() && s.int_range().is_some_and(|(lo, hi)| (lo..=hi).contains(&i))
                    }
                    Lit::Bits(b) => s.is_float() && (s.bits() >= 64 || b >> s.bits() == 0),
                };
                ensure(Rule::ConstBits, ok)?;
                let konst = match lit {
                    Lit::Int(i) => Some(i),
                    _ => None,
                };
                (scalar(s), true, konst)
            }
            Op::Param(p) => {
                let t = self.k.params.get(p.0 as usize).copied();
                ensure(Rule::NoSuchParam, t.is_some())?;
                (scalar(t.unwrap_or(U32)), true, None)
            }
            Op::Builtin(b) => {
                let uniform = !matches!(b, Builtin::Lane(_) | Builtin::SubgroupLane);
                (scalar(U32), uniform, None)
            }
            Op::Unary(u, a) => {
                let t = self.arith(a)?;
                let ok = match u {
                    UnOp::Neg | UnOp::Abs => {
                        t.is_float() || t.class() == crate::types::Class::SignedInt
                    }
                    UnOp::Sqrt | UnOp::Floor | UnOp::Ceil | UnOp::Trunc | UnOp::RoundEven => {
                        t.is_float()
                    }
                    UnOp::Not => t == Bool || t.is_int(),
                };
                ensure(Rule::OperandType, ok)?;
                (scalar(t), self.uniform(a), None)
            }
            Op::Binary(b, x, y) => {
                let tx = self.arith(x)?;
                let ty = self.arith(y)?;
                let ok = match b {
                    BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::Div
                    | BinOp::Rem
                    | BinOp::Min
                    | BinOp::Max => tx.is_arith(),
                    BinOp::Copysign => tx.is_float(),
                    BinOp::And | BinOp::Or | BinOp::Xor => tx == Bool || tx.is_int(),
                    BinOp::Shl | BinOp::Shr => tx.is_int(),
                };
                ensure(Rule::OperandType, tx == ty && ok)?;
                (scalar(tx), self.uniform(x) && self.uniform(y), None)
            }
            Op::Cmp(c, x, y) => {
                let tx = self.arith(x)?;
                let ty = self.arith(y)?;
                let ok = tx.is_arith() || (tx == Bool && matches!(c, CmpOp::Eq | CmpOp::Ne));
                ensure(Rule::OperandType, tx == ty && ok)?;
                (scalar(Bool), self.uniform(x) && self.uniform(y), None)
            }
            Op::Select(c, a, b) => {
                let tc = self.ty(c)?;
                let ta = self.ty(a)?;
                let tb = self.ty(b)?;
                ensure(Rule::OperandType, tc == scalar(Bool) && ta == tb)?;
                (
                    ta,
                    self.uniform(c) && self.uniform(a) && self.uniform(b),
                    None,
                )
            }
            Op::Convert { to, mode, src } => {
                self.scalar_ok(to)?;
                let from = self.scalar(src)?;
                match conversion(from, to) {
                    ConvKind::Refused => {
                        ensure(
                            Rule::StorageConversion,
                            !from.is_storage() && !to.is_storage(),
                        )?;
                        ensure(Rule::OperandType, false)?;
                    }
                    ConvKind::Exact => ensure(Rule::ExactConversionHasRounding, mode.is_none())?,
                    ConvKind::Narrowing => {
                        ensure(Rule::NarrowingNeedsRounding, mode.is_some())?;
                        let int_to_int = from.is_int() && to.is_int();
                        match mode {
                            Some(Mode::Wrap) => ensure(Rule::ConversionMode, int_to_int)?,
                            Some(Mode::NearestEven | Mode::TowardZero) => {
                                ensure(Rule::ConversionMode, !int_to_int)?
                            }
                            Some(Mode::Stochastic(r)) => {
                                let into_int = to.is_int() || matches!(to, I4 | U4);
                                ensure(Rule::ConversionMode, !into_int)?;
                                let rt = self.ty(r)?;
                                ensure(Rule::OperandType, rt == scalar(U32))?;
                            }
                            None => {}
                        }
                    }
                }
                let uniform = self.uniform(src)
                    && match mode {
                        Some(Mode::Stochastic(r)) => self.uniform(r),
                        _ => true,
                    };
                (scalar(to), uniform, None)
            }
            Op::Load { mem, index } => {
                let m = self.mem(mem)?;
                self.index(index, m)?;
                (
                    scalar(m.elem),
                    m.space == Space::Constant && self.uniform(index),
                    None,
                )
            }
            Op::Atomic {
                order: _,
                scope,
                mem,
                index,
                value,
                ..
            } => {
                let m = self.atomic_mem(mem, scope)?;
                self.writable(m)?;
                self.index(index, m)?;
                let t = self.scalar(value)?;
                ensure(Rule::OperandType, t == m.elem)?;
                (scalar(m.elem), false, None)
            }
            Op::AtomicCas {
                order: _,
                scope,
                mem,
                index,
                expected,
                value,
            } => {
                let m = self.atomic_mem(mem, scope)?;
                self.writable(m)?;
                self.index(index, m)?;
                let te = self.scalar(expected)?;
                let tv = self.scalar(value)?;
                ensure(Rule::OperandType, te == m.elem && tv == m.elem)?;
                (scalar(m.elem), false, None)
            }
            Op::AtomicLoad {
                order,
                scope,
                mem,
                index,
            } => {
                let m = self.atomic_mem(mem, scope)?;
                ensure(
                    Rule::Ordering,
                    !matches!(order, Order::Release | Order::AcqRel),
                )?;
                self.index(index, m)?;
                (scalar(m.elem), false, None)
            }
            Op::SgReduce(_, a) => {
                let t = self.arith(a)?;
                ensure(Rule::OperandType, t.is_arith())?;
                let fixed_order = matches!(self.k.profile, Profile::Exact | Profile::IntExact);
                ensure(Rule::ProfileReduction, !(fixed_order && t.is_float()))?;
                ensure(Rule::SubgroupDivergent, self.divergent == 0)?;
                (scalar(t), false, None)
            }
            Op::SgBallot(a) => {
                let t = self.ty(a)?;
                ensure(Rule::OperandType, t == scalar(Bool))?;
                ensure(Rule::SubgroupDivergent, self.divergent == 0)?;
                (scalar(U64), false, None)
            }
            Op::SgLane(_, a, lane) => {
                let t = self.arith(a)?;
                let tl = self.ty(lane)?;
                ensure(Rule::OperandType, tl == scalar(U32))?;
                ensure(Rule::SubgroupDivergent, self.divergent == 0)?;
                (scalar(t), false, None)
            }
            Op::FragLoad {
                ty,
                mem,
                index,
                stride,
            } => {
                self.frag_ok(ty)?;
                let m = self.mem(mem)?;
                ensure(Rule::FragType, m.elem == ty.elem)?;
                self.index(index, m)?;
                self.index_ty(stride)?;
                ensure(Rule::FragmentDivergent, self.divergent == 0)?;
                (Ty::Frag(ty), false, None)
            }
            Op::FragFill { ty, value } => {
                self.frag_ok(ty)?;
                let t = self.scalar(value)?;
                ensure(Rule::OperandType, t == ty.elem)?;
                ensure(Rule::FragmentDivergent, self.divergent == 0)?;
                (Ty::Frag(ty), false, None)
            }
            Op::Mma { a, b, c } => {
                let (fa, fb, fc) = (self.frag(a)?, self.frag(b)?, self.frag(c)?);
                ensure(
                    Rule::FragRole,
                    fa.role == Role::A && fb.role == Role::B && fc.role == Role::C,
                )?;
                ensure(
                    Rule::MmaShape,
                    fa.rows == fc.rows && fb.cols == fc.cols && fa.cols == fb.rows,
                )?;
                let acc_ok = match fa.elem {
                    I8 | U8 => fc.elem == I32,
                    F16 => matches!(fc.elem, F16 | F32),
                    _ => fc.elem == F32,
                };
                ensure(Rule::FragType, fa.elem == fb.elem && acc_ok)?;
                let integer = fa.elem.is_int();
                let profile_ok = integer
                    || match self.k.profile {
                        Profile::Exact | Profile::IntExact => false,
                        Profile::FmaOk => fc.elem == F32,
                        Profile::MmaF16Acc { .. } | Profile::Fast => true,
                    };
                ensure(Rule::ProfileMma, profile_ok)?;
                ensure(Rule::FragmentDivergent, self.divergent == 0)?;
                (Ty::Frag(fc), false, None)
            }
        })
    }
}
