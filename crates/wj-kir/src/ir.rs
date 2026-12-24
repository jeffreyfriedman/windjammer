//! The data model: a kernel is a header (profile, group shape, memory, parameters) and one structured body of
//! per-lane SSA statements.
//!
//! Every value is defined exactly once, by number: the definitions of a kernel, in text order, are `%0, %1, ...`
//! (`validate` checks this), so a later pass can keep a value table indexed by `Val`. Control flow is structured:
//! `if` and the counted `loop` own regions, a region ends in a `yield`, and a value defined inside a region is
//! visible only there. Results leave a region through `yield`, into the `if`'s or `loop`'s results.

use crate::types::{Frag, Scalar};

/// An SSA value, by number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Val(pub u32);

/// A memory binding, by its index in `Kernel::mems`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MemId(pub u32);

/// A launch parameter (a uniform scalar), by its index in `Kernel::params`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParamId(pub u32);

/// The precision profile of a kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// IEEE per op, no contraction, fixed reduction order.
    Exact,
    /// Integer matrix units with an exact float epilogue.
    IntExact,
    /// Contraction allowed where the source marks it.
    FmaOk,
    /// Split `f16` accumulation: `chunk` elements of K in the narrow accumulator, then into `f32`.
    MmaF16Acc { chunk: u32 },
    /// Contraction, reassociation and approximate transcendentals.
    Fast,
}

/// Where a memory binding lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    /// All lanes of all groups; owned by the host.
    Device,
    /// The lanes of one group, for one group's run.
    Group,
    /// One lane.
    Lane,
    /// All lanes, read-only, for one launch.
    Constant,
}

/// What the kernel may do to a memory binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    ReadWrite,
}

/// A memory binding: `len` elements of `elem` in `space`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mem {
    pub space: Space,
    pub elem: Scalar,
    pub len: u32,
    pub access: Access,
}

/// The scope of a barrier, fence or atomic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Subgroup,
    Group,
    Device,
}

/// The memory ordering of an atomic or fence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Relaxed,
    Acquire,
    Release,
    AcqRel,
    SeqCst,
}

/// A named rounding, or `wrap` for an integer narrowed into a smaller integer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    NearestEven,
    TowardZero,
    /// Round up or down with a probability from the caller's random bits (a `u32` value).
    Stochastic(Val),
    Wrap,
}

/// A launch axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

/// A value the launch provides per lane. All are `u32`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    /// The lane's index in its group.
    Lane(Axis),
    /// The group's index in the grid.
    Group(Axis),
    /// The group shape.
    GroupSize(Axis),
    /// The grid shape in groups.
    Groups(Axis),
    SubgroupLane,
    SubgroupSize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Abs,
    Sqrt,
    Floor,
    Ceil,
    Trunc,
    RoundEven,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Min,
    Max,
    Copysign,
    And,
    Or,
    Xor,
    Shl,
    Shr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

/// A read-modify-write atomic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomicOp {
    Add,
    Min,
    Max,
    And,
    Or,
    Xor,
    Exchange,
}

/// A subgroup reduction or scan over one value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SgReduce {
    Sum,
    Min,
    Max,
    PrefixSum,
}

/// A subgroup operation that reads another lane's value: `broadcast` from a lane, `shuffle_xor` by a lane mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SgLane {
    Broadcast,
    ShuffleXor,
}

/// A literal. Floats are carried as their bit pattern, so a constant round-trips by bits (signed zero and NaN
/// payloads included); integers as their mathematical value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lit {
    Bool(bool),
    Int(i128),
    Bits(u64),
}

/// An operation that defines one value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Const(Scalar, Lit),
    Param(ParamId),
    Builtin(Builtin),
    Unary(UnOp, Val),
    Binary(BinOp, Val, Val),
    Cmp(CmpOp, Val, Val),
    /// `if p { a } else { b }`, lane-wise.
    Select(Val, Val, Val),
    /// Convert to `to`; `mode` is `None` exactly when the conversion is exact.
    Convert {
        to: Scalar,
        mode: Option<Mode>,
        src: Val,
    },
    Load {
        mem: MemId,
        index: Val,
    },
    /// Returns the value before the operation.
    Atomic {
        op: AtomicOp,
        order: Order,
        scope: Scope,
        mem: MemId,
        index: Val,
        value: Val,
    },
    /// Compare and swap; returns the value before.
    AtomicCas {
        order: Order,
        scope: Scope,
        mem: MemId,
        index: Val,
        expected: Val,
        value: Val,
    },
    AtomicLoad {
        order: Order,
        scope: Scope,
        mem: MemId,
        index: Val,
    },
    SgReduce(SgReduce, Val),
    /// A `u64` mask of the subgroup's lanes whose `bool` is true.
    SgBallot(Val),
    SgLane(SgLane, Val, Val),
    /// Load a fragment of type `ty` from `mem`, row `r` starting at `index + r * stride`.
    FragLoad {
        ty: Frag,
        mem: MemId,
        index: Val,
        stride: Val,
    },
    /// A fragment of type `ty` with every element `value`.
    FragFill {
        ty: Frag,
        value: Val,
    },
    /// `a * b + c` on matrix fragments.
    Mma {
        a: Val,
        b: Val,
        c: Val,
    },
}

/// A loop-carried value: `param` holds `init` on the first trip and the body's yield after each trip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Carry {
    pub param: Val,
    pub init: Val,
}

/// A statement of a region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stmt {
    Let {
        dst: Val,
        op: Op,
    },
    Store {
        mem: MemId,
        index: Val,
        value: Val,
    },
    AtomicStore {
        order: Order,
        scope: Scope,
        mem: MemId,
        index: Val,
        value: Val,
    },
    /// Store a fragment, row `r` at `index + r * stride`.
    FragStore {
        mem: MemId,
        index: Val,
        stride: Val,
        frag: Val,
    },
    Barrier(Scope),
    Fence {
        order: Order,
        scope: Scope,
    },
    /// Record fault `code` for this lane when `cond` holds (the bounds-check flag write).
    Fault {
        code: u32,
        cond: Val,
    },
    If {
        results: Vec<Val>,
        cond: Val,
        then_region: Region,
        else_region: Region,
    },
    /// For `var` from `lo` while `var < hi`, by `step`, with `carries` threaded through each trip; the results are
    /// the carries' final values.
    Loop {
        results: Vec<Val>,
        var: Val,
        lo: Val,
        hi: Val,
        step: u32,
        carries: Vec<Carry>,
        body: Region,
    },
}

/// A list of statements and the values it yields to its parent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    pub stmts: Vec<Stmt>,
    pub yields: Vec<Val>,
}

/// A kernel: its header and its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kernel {
    pub name: String,
    pub profile: Profile,
    /// Lanes per group, per axis.
    pub group: [u32; 3],
    /// A required subgroup width, if the kernel needs one.
    pub subgroup: Option<u32>,
    pub mems: Vec<Mem>,
    pub params: Vec<Scalar>,
    /// The body yields nothing.
    pub body: Region,
}
