//! The kernel IR a compute job carries: one SSA list per lane, a closed op set, no loops, no addressing other than
//! `buf[i + c]` (design `interp-gpu-worker.md` §3.3 T1/T2). The worker trusts nothing in it: `validate` checks every
//! operand refers back, every type, every buffer role and every bound before a device sees the kernel, and `eval` is the
//! reference semantics (the fake device, and the definition a real lowering must match bit for bit).

use crate::caps::Caps;

/// The kernel's float width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    F32,
    F64,
}

/// A buffer's element kind. Float buffers have the kernel's width; integer buffers travel as `i64`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufKind {
    Float,
    Int,
}

/// A value's type in the IR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    F,
    I,
    B,
    /// A store: no value.
    None,
}

/// The float operations (the interpreter's semantics: IEEE at the kernel's width, Rust's `round`, `min`, `max`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FOp {
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Abs,
    Sqrt,
    Floor,
    Ceil,
    Trunc,
    Round,
    Min,
    Max,
    Copysign,
}

impl FOp {
    pub const ALL: [FOp; 14] = [
        FOp::Add,
        FOp::Sub,
        FOp::Mul,
        FOp::Div,
        FOp::Neg,
        FOp::Abs,
        FOp::Sqrt,
        FOp::Floor,
        FOp::Ceil,
        FOp::Trunc,
        FOp::Round,
        FOp::Min,
        FOp::Max,
        FOp::Copysign,
    ];
    /// Takes a second operand.
    pub fn binary(self) -> bool {
        matches!(self, FOp::Add | FOp::Sub | FOp::Mul | FOp::Div | FOp::Min | FOp::Max | FOp::Copysign)
    }
}

/// Comparisons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl CmpOp {
    pub const ALL: [CmpOp; 6] = [CmpOp::Lt, CmpOp::Le, CmpOp::Gt, CmpOp::Ge, CmpOp::Eq, CmpOp::Ne];
}

/// A value: the index of the op that defines it.
pub type R = u32;

/// One op of a lane's SSA list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// `bufs[b][i + off]`, a float buffer.
    Load(u32, i64),
    /// `bufs[b][i + off]`, an integer buffer.
    LoadInt(u32, i64),
    /// Uniform `u` (float, int or bool by its declared type).
    UniF(u32),
    UniI(u32),
    UniB(u32),
    /// `bufs[b].len()`.
    Len(u32),
    /// A float constant (its bits at f64; at f32 it must be an f32 value).
    ConstF(f64),
    ConstI(i64),
    ConstB(bool),
    /// `i + off`, an int.
    Counter(i64),
    /// `(i + off) as F`.
    Lane(i64),
    F(FOp, R, Option<R>),
    Cmp(CmpOp, R, R),
    Not(R),
    And(R, R),
    Or(R, R),
    /// `if p { a } else { b }`.
    Select(R, R, R),
    /// `bufs[b][i] = v`.
    Store(u32, R),
}

/// One buffer of a job.
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    /// Float elements, stored at f64 (an f32 kernel's elements are f32 values).
    Float(Vec<f64>),
    Int(Vec<i64>),
}

impl Data {
    pub fn len(&self) -> usize {
        match self {
            Data::Float(v) => v.len(),
            Data::Int(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn kind(&self) -> BufKind {
        match self {
            Data::Float(_) => BufKind::Float,
            Data::Int(_) => BufKind::Int,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Buf {
    pub data: Data,
    /// The kernel stores into it (lanes `lo..lo+n`).
    pub written: bool,
}

/// A uniform's value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Uni {
    F(f64),
    I(i64),
    B(bool),
}

/// A compute kernel and its launch: lanes `i` in `lo..lo + n`.
#[derive(Clone, Debug, PartialEq)]
pub struct Kernel {
    pub width: Width,
    pub lo: i64,
    pub n: u32,
    pub bufs: Vec<Buf>,
    pub unis: Vec<Uni>,
    pub ops: Vec<Op>,
}

/// Why a kernel is refused (`validate`): the first rule it breaks, by a fixed text (T9: never echoes job bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Cap(&'static str),
    Operand(&'static str),
    Type(&'static str),
    Bounds(&'static str),
    Role(&'static str),
}

impl Invalid {
    pub fn text(self) -> &'static str {
        match self {
            Invalid::Cap(s) | Invalid::Operand(s) | Invalid::Type(s) | Invalid::Bounds(s) | Invalid::Role(s) => s,
        }
    }
}

fn exact_f32(x: f64) -> bool {
    x.is_nan() || (x as f32) as f64 == x
}

/// Check a kernel completely; `Ok` gives each op's type. Nothing the client proved is trusted (T1, T2).
pub fn validate(k: &Kernel, caps: &Caps) -> Result<Vec<Ty>, Invalid> {
    if k.ops.len() > caps.max_ops {
        return Err(Invalid::Cap("too many ops"));
    }
    if k.bufs.len() > caps.max_bufs {
        return Err(Invalid::Cap("too many buffers"));
    }
    if k.unis.len() > caps.max_unis {
        return Err(Invalid::Cap("too many uniforms"));
    }
    if k.n == 0 || k.n as u64 > caps.max_lanes {
        return Err(Invalid::Cap("lane count out of range"));
    }
    let lanes = |off: i64| -> Option<(i64, i64)> {
        let first = k.lo.checked_add(off)?;
        let last = first.checked_add(k.n as i64 - 1)?;
        Some((first, last))
    };
    for b in &k.bufs {
        if b.written {
            if b.data.kind() != BufKind::Float {
                return Err(Invalid::Role("a written buffer must be a float buffer"));
            }
            let (first, last) = lanes(0).ok_or(Invalid::Bounds("lane range overflows"))?;
            if first < 0 || last >= b.data.len() as i64 {
                return Err(Invalid::Bounds("a written buffer does not cover the lanes"));
            }
        }
        if let (Width::F32, Data::Float(v)) = (k.width, &b.data) {
            if !v.iter().all(|x| exact_f32(*x)) {
                return Err(Invalid::Type("an f32 buffer holds a value that is not an f32"));
            }
        }
    }
    let mut tys: Vec<Ty> = Vec::with_capacity(k.ops.len());
    let mut stores = 0usize;
    for op in &k.ops {
        let at = |r: R| -> Result<Ty, Invalid> { tys.get(r as usize).copied().ok_or(Invalid::Operand("an operand does not refer back")) };
        let buf = |b: u32| -> Result<&Buf, Invalid> { k.bufs.get(b as usize).ok_or(Invalid::Operand("no such buffer")) };
        let load = |b: &Buf, off: i64, kind: BufKind| -> Result<(), Invalid> {
            if b.data.kind() != kind {
                return Err(Invalid::Type("a load names a buffer of the other kind"));
            }
            if b.written && off != 0 {
                return Err(Invalid::Role("a written buffer is read at another lane"));
            }
            let (first, last) = lanes(off).ok_or(Invalid::Bounds("lane range overflows"))?;
            if first < 0 || last >= b.data.len() as i64 {
                return Err(Invalid::Bounds("a load reads outside its buffer"));
            }
            Ok(())
        };
        let uni = |u: u32, want: fn(&Uni) -> bool| -> Result<(), Invalid> {
            match k.unis.get(u as usize) {
                None => Err(Invalid::Operand("no such uniform")),
                Some(x) if !want(x) => Err(Invalid::Type("a uniform has another type")),
                Some(Uni::F(x)) if k.width == Width::F32 && !exact_f32(*x) => Err(Invalid::Type("an f32 uniform is not an f32")),
                Some(_) => Ok(()),
            }
        };
        let t = match *op {
            Op::Load(b, off) => {
                load(buf(b)?, off, BufKind::Float)?;
                Ty::F
            }
            Op::LoadInt(b, off) => {
                load(buf(b)?, off, BufKind::Int)?;
                Ty::I
            }
            Op::UniF(u) => {
                uni(u, |x| matches!(x, Uni::F(_)))?;
                Ty::F
            }
            Op::UniI(u) => {
                uni(u, |x| matches!(x, Uni::I(_)))?;
                Ty::I
            }
            Op::UniB(u) => {
                uni(u, |x| matches!(x, Uni::B(_)))?;
                Ty::B
            }
            Op::Len(b) => {
                buf(b)?;
                Ty::I
            }
            Op::ConstF(x) => {
                if k.width == Width::F32 && !exact_f32(x) {
                    return Err(Invalid::Type("an f32 constant is not an f32"));
                }
                Ty::F
            }
            Op::ConstI(_) => Ty::I,
            Op::ConstB(_) => Ty::B,
            Op::Counter(off) | Op::Lane(off) => {
                lanes(off).ok_or(Invalid::Bounds("lane range overflows"))?;
                if matches!(op, Op::Counter(_)) {
                    Ty::I
                } else {
                    Ty::F
                }
            }
            Op::F(f, a, b) => {
                if at(a)? != Ty::F {
                    return Err(Invalid::Type("a float op on a non-float"));
                }
                match (f.binary(), b) {
                    (true, Some(b)) if at(b)? == Ty::F => {}
                    (true, Some(_)) => return Err(Invalid::Type("a float op on a non-float")),
                    (false, None) => {}
                    _ => return Err(Invalid::Operand("a float op has the wrong operand count")),
                }
                Ty::F
            }
            Op::Cmp(c, a, b) => {
                let (ta, tb) = (at(a)?, at(b)?);
                if ta != tb || ta == Ty::None || (ta == Ty::B && !matches!(c, CmpOp::Eq | CmpOp::Ne)) {
                    return Err(Invalid::Type("a comparison of mismatched or unordered types"));
                }
                Ty::B
            }
            Op::Not(a) => {
                if at(a)? != Ty::B {
                    return Err(Invalid::Type("a logic op on a non-bool"));
                }
                Ty::B
            }
            Op::And(a, b) | Op::Or(a, b) => {
                if at(a)? != Ty::B || at(b)? != Ty::B {
                    return Err(Invalid::Type("a logic op on a non-bool"));
                }
                Ty::B
            }
            Op::Select(p, a, b) => {
                let (ta, tb) = (at(a)?, at(b)?);
                if at(p)? != Ty::B || ta != tb || ta == Ty::None {
                    return Err(Invalid::Type("a select of mismatched types"));
                }
                ta
            }
            Op::Store(b, v) => {
                if !buf(b)?.written {
                    return Err(Invalid::Role("a store into a buffer not declared written"));
                }
                if at(v)? != Ty::F {
                    return Err(Invalid::Type("a store of a non-float"));
                }
                stores += 1;
                Ty::None
            }
        };
        tys.push(t);
    }
    if stores == 0 {
        return Err(Invalid::Role("the kernel stores nothing"));
    }
    Ok(tys)
}

/// A lane's value during evaluation (the scratch of `eval_lane`).
#[derive(Clone, Copy, Debug)]
pub enum V {
    F(f64),
    I(i64),
    B(bool),
    None,
}

/// Round to the kernel's width (f32 values are kept at f64, exactly).
fn at_width(w: Width, x: f64) -> f64 {
    match w {
        Width::F32 => x as f32 as f64,
        Width::F64 => x,
    }
}

fn fop(w: Width, f: FOp, a: f64, b: f64) -> f64 {
    match w {
        Width::F32 => {
            let (a, b) = (a as f32, b as f32);
            (match f {
                FOp::Add => a + b,
                FOp::Sub => a - b,
                FOp::Mul => a * b,
                FOp::Div => a / b,
                FOp::Neg => -a,
                FOp::Abs => a.abs(),
                FOp::Sqrt => a.sqrt(),
                FOp::Floor => a.floor(),
                FOp::Ceil => a.ceil(),
                FOp::Trunc => a.trunc(),
                FOp::Round => a.round(),
                FOp::Min => a.min(b),
                FOp::Max => a.max(b),
                FOp::Copysign => a.copysign(b),
            }) as f64
        }
        Width::F64 => match f {
            FOp::Add => a + b,
            FOp::Sub => a - b,
            FOp::Mul => a * b,
            FOp::Div => a / b,
            FOp::Neg => -a,
            FOp::Abs => a.abs(),
            FOp::Sqrt => a.sqrt(),
            FOp::Floor => a.floor(),
            FOp::Ceil => a.ceil(),
            FOp::Trunc => a.trunc(),
            FOp::Round => a.round(),
            FOp::Min => a.min(b),
            FOp::Max => a.max(b),
            FOp::Copysign => a.copysign(b),
        },
    }
}

/// The reference float op at width (IEEE, Rust's `round`, `min`, `max`).
pub fn fop_ref(w: Width, f: FOp, a: f64, b: f64) -> f64 {
    fop(w, f, a, b)
}

fn cmp<T: PartialOrd>(c: CmpOp, a: T, b: T) -> bool {
    match c {
        CmpOp::Lt => a < b,
        CmpOp::Le => a <= b,
        CmpOp::Gt => a > b,
        CmpOp::Ge => a >= b,
        CmpOp::Eq => a == b,
        CmpOp::Ne => a != b,
    }
}

/// Evaluation options of the fake device (never set by a job).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvalMode {
    /// Flush subnormal float results to zero (a device without the precise contract).
    pub ftz: bool,
    /// The exact lowering's lane guards (design `interp-gpu-offload-a1.md` §3.5). Off: every lane is answered and
    /// stores land at once. On: a lane any guard fires on is flagged, writes nothing, and `eval_lane` returns true.
    pub guards: Guards,
    /// The device primitives the exact lowering's helpers are built on (fault injection; `Exact` is IEEE).
    pub native: Native,
}

/// Which guard table an evaluation follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Guards {
    #[default]
    Off,
    /// The specification (`spec_guards`): the oracle every device's flag set must equal.
    Spec,
    /// The lowering's own table (`lower::plan`): what a lowered kernel checks, so a fake device is exactly as
    /// strong as the WGSL it stands in for.
    Lowered,
}

/// A device's primitive float operations, as the fake models them under the exact lowering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Native {
    /// IEEE, correctly rounded: the reference.
    #[default]
    Exact,
    /// Native division up to 2 ULP off; the lowering's residual step must repair it. A real device may do this: WGSL
    /// allows 2.5 ULP for f32 division, and for f64 neither WGSL nor Vulkan requires a correctly rounded division
    /// (Vulkan: "the precision of double-precision instructions is at least that of single precision"). The fake
    /// device runs it through `lower::model`; `lower::wgsl::emit_over` runs the same model on a real adapter.
    Div25Ulp,
    /// Native square root 1 ULP off; the lowering's residual step must repair it.
    Sqrt1Ulp,
    /// Native division and square root anywhere the specs allow, picked by a seeded hash (`Bound`): the error model
    /// the lowering is proven against. `lower::model` runs it on the fake device, and `lower::wgsl::emit_over` runs
    /// the same model inside the shader on a real adapter.
    Bounded(Bound),
    /// Multiply-add contraction: a product feeding an add or subtract is fused unless the lowering barriers it.
    Contract,
    /// f64 results below the normal range flush to zero; the lowering's guards must flag every lane it touches.
    FtzF64,
}

/// The error model of a device's native division and square root, at the bounds the specs give.
///
/// The specs (cited at `Bound::spec`) bound a native quotient or square root by a number of ULP of the exact result
/// t, where ULP(t) is the gap between the two floats around t (WGSL §"Floating Point Accuracy", Vulkan
/// `spirvenv-ulp`), measured at single precision for both widths. At an exact power of two that gap is the smaller
/// one below t (`spirvenv-ulp` takes the minimum distance between floats around t). The model returns, for every
/// call, one float within that bound of t, chosen by a hash of the seed and the operands' bits: 1 call in 4 returns
/// the lowest float the bound allows, 1 in 4 the highest, and the rest any float in between, binade crossings
/// included. Every choice is computed in integer arithmetic (the exact quotient or root to 3 extra bits plus a
/// sticky bit), so the model itself never relies on a float operation.
///
/// Outside the range the specs bound (`|y|` in [2^-126, 2^126] for division, and single precision's normal range for
/// every operand and result, the narrower limit used at both widths), WGSL leaves the accuracy undefined, and the
/// model returns an arbitrary float: the numerator (or the square root's operand) with its top 23 fraction bits
/// scrambled by the hash, and a negative square root operand is treated the same way. The lowering never calls the
/// native ops there: f32 lanes stay inside the window `kir::window`, and f64 operands are moved into [1, 4) by exact
/// exponent edits first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound {
    /// Picks each call's result.
    pub seed: u32,
    /// The division's bound, in half ULP.
    pub div_half_ulps: u32,
    /// The square root's bound, in half ULP.
    pub sqrt_half_ulps: u32,
    /// The significand bits, implicit bit included, that a ULP is measured at (24, single precision, at both widths).
    pub precision: u32,
}

impl Bound {
    /// The bounds the specs give a device, with `seed` picking each call's error.
    ///
    /// - Division, 2.5 ULP: WGSL §"Floating Point Accuracy" (`x / y`: "2.5 ULP for |y| in the range [2^-126, 2^126]")
    ///   and Vulkan `spirvenv-precision-core-table` (OpFDiv, the same bound and range).
    /// - Square root, 10 ULP: both specs give `sqrt` "Inherited from 1.0 / inverseSqrt(x)", with inverseSqrt 2 ULP.
    ///   inverseSqrt's error is at most 2^-22 relative and the division's at most 2.5 * 2^-23, so the inherited
    ///   error is at most 4.5 * 2^-23 * sqrt(x) / (1 - 2^-22) < 9.01 ULP(sqrt(x)); 10 ULP covers it.
    /// - Precision 24 at f64 too: Vulkan `spirvenv-precision-operation` says only "The precision of double-precision
    ///   instructions is at least that of single precision", and WGSL has no f64.
    pub const fn spec(seed: u32) -> Bound {
        Bound {
            seed,
            div_half_ulps: 5,
            sqrt_half_ulps: 20,
            precision: 24,
        }
    }
}

/// Guard bits (`spec_guards`, `lower::plan`).
pub mod guard {
    /// An input (load, float uniform, float constant) that is subnormal, infinite or NaN.
    pub const LOAD: u16 = 1;
    /// A result of `+ - * / sqrt` that is subnormal, infinite or NaN.
    pub const RESULT: u16 = 2;
    /// A product of two nonzeros whose exponents could reach the subnormal range (FTZ-proof underflow check).
    pub const MUL_UNDERFLOW: u16 = 4;
    /// A zero sum of operands that do not cancel (an FTZ'd subnormal sum).
    pub const ADD_ZERO: u16 = 8;
    /// A zero difference of unequal operands (an FTZ'd subnormal difference).
    pub const SUB_ZERO: u16 = 16;
    /// Division by zero, or exponents outside the residual algorithm's window.
    pub const DIV_RANGE: u16 = 32;
    /// Square root of a negative, or an exponent outside the residual algorithm's window.
    pub const SQRT_RANGE: u16 = 64;
    /// `min`/`max` of `+0` and `-0` (the interpreter's choice is not specified).
    pub const SIGNED_ZERO_TIE: u16 = 128;
    /// `(i + off) as F` that is not exact at the width (beyond 2^24 or 2^53).
    pub const LANE_RANGE: u16 = 256;
}

/// The guards the specification requires on `op` (design `interp-gpu-offload-a1.md` §3.5).
pub fn spec_guards(op: &Op) -> u16 {
    use guard::*;
    match op {
        Op::Load(..) | Op::UniF(_) | Op::ConstF(_) => LOAD,
        Op::Lane(_) => LANE_RANGE,
        Op::F(FOp::Add, ..) => RESULT | ADD_ZERO,
        Op::F(FOp::Sub, ..) => RESULT | SUB_ZERO,
        Op::F(FOp::Mul, ..) => RESULT | MUL_UNDERFLOW,
        Op::F(FOp::Div, ..) => RESULT | DIV_RANGE,
        Op::F(FOp::Sqrt, ..) => RESULT | SQRT_RANGE,
        Op::F(FOp::Min | FOp::Max, ..) => SIGNED_ZERO_TIE,
        _ => 0,
    }
}

/// A float's bits at width, widened.
pub fn bits_at(w: Width, x: f64) -> u64 {
    match w {
        Width::F32 => (x as f32).to_bits() as u64,
        Width::F64 => x.to_bits(),
    }
}

/// (exponent field, fraction field, all-ones exponent, bias) of `x` at width.
fn fields(w: Width, x: f64) -> (i32, u64, i32, i32) {
    let b = bits_at(w, x);
    match w {
        Width::F32 => (((b >> 23) & 0xFF) as i32, b & 0x7F_FFFF, 0xFF, 127),
        Width::F64 => (
            ((b >> 52) & 0x7FF) as i32,
            b & 0xF_FFFF_FFFF_FFFF,
            0x7FF,
            1023,
        ),
    }
}

/// Subnormal, infinite or NaN at width.
pub fn special(w: Width, x: f64) -> bool {
    let (e, f, all, _) = fields(w, x);
    e == all || (e == 0 && f != 0)
}

/// The window of unbiased exponents the residual division and square root are exact in (`DIV_RANGE`, `SQRT_RANGE`).
pub fn window(w: Width) -> (i32, i32) {
    match w {
        Width::F32 => (-74, 111),
        Width::F64 => (-912, 992),
    }
}

fn outside(w: Width, e: i32) -> bool {
    let (lo, hi) = window(w);
    e < lo || e > hi
}

/// Whether guard bit `g` fires on an op with operands `a`, `b` and result `r` (one bit at a time).
pub fn guard_fires(w: Width, g: u16, a: f64, b: f64, r: f64) -> bool {
    let (ea, _, _, bias) = fields(w, a);
    let (eb, _, _, _) = fields(w, b);
    match g {
        guard::LOAD => special(w, r),
        guard::RESULT => special(w, r),
        guard::MUL_UNDERFLOW => a != 0.0 && b != 0.0 && ea + eb <= bias + 2,
        guard::ADD_ZERO => r == 0.0 && a != -b,
        guard::SUB_ZERO => r == 0.0 && a != b,
        guard::DIV_RANGE => {
            b == 0.0
                || (a != 0.0
                    && (outside(w, ea - bias) || outside(w, eb - bias) || outside(w, ea - eb)))
        }
        guard::SQRT_RANGE => a != 0.0 && (a < 0.0 || outside(w, ea - bias)),
        guard::SIGNED_ZERO_TIE => a == b && bits_at(w, a) != bits_at(w, b),
        _ => false,
    }
}

/// The largest `|i + off|` that converts to the width exactly (`LANE_RANGE`).
pub fn lane_limit(w: Width) -> i64 {
    match w {
        Width::F32 => 1 << 24,
        Width::F64 => 1 << 53,
    }
}

/// Run lane `lane` (0-based) of a validated kernel, storing into `out` (one array per buffer; written buffers only).
/// Returns whether the lane is flagged (only with `mode.guards` on; a flagged lane stores nothing).
pub fn eval_lane(
    k: &Kernel,
    lane: u32,
    out: &mut [Vec<f64>],
    mode: EvalMode,
    scratch: &mut Vec<V>,
) -> bool {
    if mode.guards != Guards::Off {
        return eval_guarded(k, lane, out, mode, scratch);
    }
    scratch.clear();
    let i = k.lo + lane as i64;
    let w = k.width;
    for op in &k.ops {
        let fl = |r: R| match scratch[r as usize] {
            V::F(x) => x,
            _ => unreachable!("validated"),
        };
        let v = match *op {
            Op::Load(b, off) => {
                let at = (i + off) as usize;
                V::F(if k.bufs[b as usize].written {
                    out[b as usize][at]
                } else {
                    match &k.bufs[b as usize].data {
                        Data::Float(v) => v[at],
                        Data::Int(_) => unreachable!("validated"),
                    }
                })
            }
            Op::F(f, a, b) => {
                let r = fop(w, f, fl(a), b.map_or(0.0, fl));
                V::F(if mode.ftz && r != 0.0 && r.abs() < min_normal(w) {
                    0.0f64.copysign(r)
                } else {
                    r
                })
            }
            Op::Store(b, v) => {
                out[b as usize][i as usize] = fl(v);
                V::None
            }
            _ => common(k, i, op, scratch),
        };
        scratch.push(v);
    }
    false
}

/// The ops whose value does not depend on the evaluation mode.
fn common(k: &Kernel, i: i64, op: &Op, scratch: &[V]) -> V {
    let g = |r: R| scratch[r as usize];
    match *op {
        Op::LoadInt(b, off) => match &k.bufs[b as usize].data {
            Data::Int(v) => V::I(v[(i + off) as usize]),
            Data::Float(_) => unreachable!("validated"),
        },
        Op::UniF(u) | Op::UniI(u) | Op::UniB(u) => match k.unis[u as usize] {
            Uni::F(x) => V::F(x),
            Uni::I(x) => V::I(x),
            Uni::B(x) => V::B(x),
        },
        Op::Len(b) => V::I(k.bufs[b as usize].data.len() as i64),
        Op::ConstF(x) => V::F(at_width(k.width, x)),
        Op::ConstI(x) => V::I(x),
        Op::ConstB(x) => V::B(x),
        Op::Counter(off) => V::I(i + off),
        Op::Lane(off) => V::F(match k.width {
            Width::F32 => (i + off) as f32 as f64,
            Width::F64 => (i + off) as f64,
        }),
        Op::Cmp(c, a, b) => V::B(match (g(a), g(b)) {
            (V::F(x), V::F(y)) => cmp(c, x, y),
            (V::I(x), V::I(y)) => cmp(c, x, y),
            (V::B(x), V::B(y)) => cmp(c, x, y),
            _ => unreachable!("validated"),
        }),
        Op::Not(a) => V::B(!matches!(g(a), V::B(true))),
        Op::And(a, b) => V::B(matches!(g(a), V::B(true)) && matches!(g(b), V::B(true))),
        Op::Or(a, b) => V::B(matches!(g(a), V::B(true)) || matches!(g(b), V::B(true))),
        Op::Select(p, a, b) => {
            if matches!(g(p), V::B(true)) {
                g(a)
            } else {
                g(b)
            }
        }
        Op::Load(..) | Op::F(..) | Op::Store(..) => {
            unreachable!("mode-dependent ops are evaluated by the caller")
        }
    }
}

/// `eval_lane` with guards: stores are deferred to a lane-local shadow and committed only if no guard fired.
fn eval_guarded(
    k: &Kernel,
    lane: u32,
    out: &mut [Vec<f64>],
    mode: EvalMode,
    scratch: &mut Vec<V>,
) -> bool {
    scratch.clear();
    let i = k.lo + lane as i64;
    let w = k.width;
    let mut shadow: Vec<Option<f64>> = vec![None; k.bufs.len()];
    let mut bad = false;
    for op in &k.ops {
        let gs = match mode.guards {
            Guards::Lowered => crate::lower::plan(op),
            _ => spec_guards(op),
        };
        let fl = |r: R| match scratch[r as usize] {
            V::F(x) => x,
            _ => unreachable!("validated"),
        };
        let v = match *op {
            Op::Load(b, off) => {
                let at = (i + off) as usize;
                let x = if k.bufs[b as usize].written {
                    shadow[b as usize].unwrap_or(out[b as usize][at])
                } else {
                    match &k.bufs[b as usize].data {
                        Data::Float(v) => v[at],
                        Data::Int(_) => unreachable!("validated"),
                    }
                };
                bad |= gs & guard::LOAD != 0 && special(w, x);
                V::F(x)
            }
            Op::UniF(_) | Op::ConstF(_) => {
                let v = common(k, i, op, scratch);
                if let V::F(x) = v {
                    bad |= gs & guard::LOAD != 0 && special(w, x);
                }
                v
            }
            Op::Lane(off) => {
                bad |=
                    gs & guard::LANE_RANGE != 0 && (i + off).unsigned_abs() > lane_limit(w) as u64;
                common(k, i, op, scratch)
            }
            Op::F(f, a, b) => {
                let (x, y) = (fl(a), b.map_or(0.0, fl));
                let mut r = if mode.native == Native::Exact {
                    fop(w, f, x, y)
                } else {
                    crate::lower::model::fop(w, mode.native, f, x, y)
                };
                if mode.native == Native::Contract && !crate::lower::BARRIER_MUL {
                    if let Some(fused) = contract(k, scratch, w, f, a, b) {
                        r = fused;
                    }
                }
                if mode.native == Native::FtzF64
                    && w == Width::F64
                    && r != 0.0
                    && r.abs() < f64::MIN_POSITIVE
                {
                    r = 0.0f64.copysign(r);
                }
                let mut bit = 1u16;
                while bit != 0 && bit <= gs {
                    if gs & bit != 0 && bit != guard::LOAD && bit != guard::LANE_RANGE {
                        bad |= guard_fires(w, bit, x, y, r);
                    }
                    bit <<= 1;
                }
                V::F(r)
            }
            Op::Store(b, v) => {
                shadow[b as usize] = Some(fl(v));
                V::None
            }
            _ => common(k, i, op, scratch),
        };
        scratch.push(v);
    }
    if !bad {
        for (b, s) in shadow.into_iter().enumerate() {
            if let Some(x) = s {
                out[b][i as usize] = x;
            }
        }
    }
    bad
}

/// A fused multiply-add for `x + y` / `x - y` when one operand is a product (the `Contract` fault).
fn contract(k: &Kernel, scratch: &[V], w: Width, f: FOp, a: R, b: Option<R>) -> Option<f64> {
    let b = b?;
    if !matches!(f, FOp::Add | FOp::Sub) {
        return None;
    }
    let val = |r: R| match scratch[r as usize] {
        V::F(x) => x,
        _ => unreachable!("validated"),
    };
    let product = |r: R| match k.ops[r as usize] {
        Op::F(FOp::Mul, p, Some(q)) => Some((val(p), val(q))),
        _ => None,
    };
    let fma = |p: f64, q: f64, c: f64| match w {
        Width::F32 => (p as f32).mul_add(q as f32, c as f32) as f64,
        Width::F64 => p.mul_add(q, c),
    };
    let sub = f == FOp::Sub;
    if let Some((p, q)) = product(a) {
        return Some(fma(p, q, if sub { -val(b) } else { val(b) }));
    }
    let (p, q) = product(b)?;
    Some(fma(if sub { -p } else { p }, q, val(a)))
}

fn min_normal(w: Width) -> f64 {
    match w {
        Width::F32 => f32::MIN_POSITIVE as f64,
        Width::F64 => f64::MIN_POSITIVE,
    }
}

/// The per-lane scratch of `eval_lane`.
pub fn scratch() -> Vec<V> {
    Vec::new()
}

/// The written buffers' working copies (a copy of each written buffer's input; empty for the others).
pub fn outputs(k: &Kernel) -> Vec<Vec<f64>> {
    k.bufs
        .iter()
        .map(|b| match (&b.data, b.written) {
            (Data::Float(v), true) => v.clone(),
            _ => Vec::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn saxpy(width: Width, n: usize) -> Kernel {
        let x: Vec<f64> = (0..n).map(|i| at_width(width, i as f64 * 0.5)).collect();
        let y: Vec<f64> = (0..n).map(|i| at_width(width, 1.0 + i as f64)).collect();
        Kernel {
            width,
            lo: 0,
            n: n as u32,
            bufs: vec![Buf { data: Data::Float(x), written: false }, Buf { data: Data::Float(y), written: true }],
            unis: vec![Uni::F(2.0)],
            ops: vec![Op::UniF(0), Op::Load(0, 0), Op::F(FOp::Mul, 0, Some(1)), Op::Load(1, 0), Op::F(FOp::Add, 2, Some(3)), Op::Store(1, 4)],
        }
    }

    fn bad(k: &Kernel) -> Invalid {
        validate(k, &Caps::default()).expect_err("refused")
    }

    #[test]
    fn a_well_formed_kernel_validates_and_evaluates() {
        let k = saxpy(Width::F32, 8);
        validate(&k, &Caps::default()).expect("valid");
        let mut out = outputs(&k);
        let mut s = scratch();
        for l in 0..k.n {
            eval_lane(&k, l, &mut out, EvalMode::default(), &mut s);
        }
        assert_eq!(out[1][3], 2.0 * 1.5 + 4.0);
    }

    #[test]
    fn forward_references_are_refused() {
        let mut k = saxpy(Width::F32, 8);
        k.ops[2] = Op::F(FOp::Mul, 0, Some(4));
        assert_eq!(bad(&k), Invalid::Operand("an operand does not refer back"));
    }

    #[test]
    fn out_of_bounds_loads_are_refused() {
        let mut k = saxpy(Width::F32, 8);
        k.ops[1] = Op::Load(0, 1); // lane 7 reads x[8]
        assert_eq!(bad(&k), Invalid::Bounds("a load reads outside its buffer"));
        k.ops[1] = Op::Load(0, -1); // lane 0 reads x[-1]
        assert_eq!(bad(&k), Invalid::Bounds("a load reads outside its buffer"));
        let mut k = saxpy(Width::F32, 8);
        k.lo = i64::MAX - 2;
        assert!(matches!(bad(&k), Invalid::Bounds(_)));
    }

    #[test]
    fn roles_and_types_are_checked() {
        let mut k = saxpy(Width::F32, 8);
        k.ops[5] = Op::Store(0, 4);
        assert_eq!(bad(&k), Invalid::Role("a store into a buffer not declared written"));
        let mut k = saxpy(Width::F32, 8);
        k.ops[3] = Op::Load(1, 1);
        assert_eq!(bad(&k), Invalid::Role("a written buffer is read at another lane"));
        let mut k = saxpy(Width::F32, 8);
        k.ops[0] = Op::UniI(0);
        assert_eq!(bad(&k), Invalid::Type("a uniform has another type"));
        let mut k = saxpy(Width::F32, 8);
        k.unis[0] = Uni::F(0.1);
        assert_eq!(bad(&k), Invalid::Type("an f32 uniform is not an f32"));
        let mut k = saxpy(Width::F32, 8);
        k.ops.pop();
        assert_eq!(bad(&k), Invalid::Role("the kernel stores nothing"));
    }

    #[test]
    fn caps_fail_closed_at_the_limit() {
        let k = saxpy(Width::F64, 8);
        let caps = Caps { max_ops: 6, max_bufs: 2, max_unis: 1, max_lanes: 8, ..Caps::default() };
        validate(&k, &caps).expect("exactly at every limit is allowed");
        assert_eq!(validate(&k, &Caps { max_ops: 5, ..caps }), Err(Invalid::Cap("too many ops")));
        assert_eq!(validate(&k, &Caps { max_bufs: 1, ..caps }), Err(Invalid::Cap("too many buffers")));
        assert_eq!(validate(&k, &Caps { max_unis: 0, ..caps }), Err(Invalid::Cap("too many uniforms")));
        assert_eq!(validate(&k, &Caps { max_lanes: 7, ..caps }), Err(Invalid::Cap("lane count out of range")));
    }
}
