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
    /// A buffer the worker already holds under the client's name `name`. The kind and length are declared so the kernel
    /// validates without the elements; the worker refuses a declaration that does not match what it holds.
    Resident { name: u64, kind: BufKind, len: u64 },
}

impl Data {
    pub fn len(&self) -> usize {
        match self {
            Data::Float(v) => v.len(),
            Data::Int(v) => v.len(),
            Data::Resident { len, .. } => *len as usize,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn kind(&self) -> BufKind {
        match self {
            Data::Float(_) => BufKind::Float,
            Data::Int(_) => BufKind::Int,
            Data::Resident { kind, .. } => *kind,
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
#[derive(Clone, Copy, Debug, Default)]
pub struct EvalMode {
    /// Flush subnormal float results to zero (a device without the precise contract).
    pub ftz: bool,
}

/// Run lane `lane` (0-based) of a validated kernel, storing into `out` (one array per buffer; written buffers only).
pub fn eval_lane(k: &Kernel, lane: u32, out: &mut [Vec<f64>], mode: EvalMode, scratch: &mut Vec<V>) {
    scratch.clear();
    let i = k.lo + lane as i64;
    let w = k.width;
    for op in &k.ops {
        let g = |r: R| scratch[r as usize];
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
                        Data::Resident { .. } => unreachable!("the device binds resident buffers"),
                    }
                })
            }
            Op::LoadInt(b, off) => match &k.bufs[b as usize].data {
                Data::Int(v) => V::I(v[(i + off) as usize]),
                Data::Float(_) => unreachable!("validated"),
                Data::Resident { .. } => unreachable!("the device binds resident buffers"),
            },
            Op::UniF(u) | Op::UniI(u) | Op::UniB(u) => match k.unis[u as usize] {
                Uni::F(x) => V::F(x),
                Uni::I(x) => V::I(x),
                Uni::B(x) => V::B(x),
            },
            Op::Len(b) => V::I(k.bufs[b as usize].data.len() as i64),
            Op::ConstF(x) => V::F(at_width(w, x)),
            Op::ConstI(x) => V::I(x),
            Op::ConstB(x) => V::B(x),
            Op::Counter(off) => V::I(i + off),
            Op::Lane(off) => V::F(match w {
                Width::F32 => (i + off) as f32 as f64,
                Width::F64 => (i + off) as f64,
            }),
            Op::F(f, a, b) => {
                let r = fop(w, f, fl(a), b.map_or(0.0, fl));
                V::F(if mode.ftz && r != 0.0 && r.abs() < min_normal(w) { 0.0f64.copysign(r) } else { r })
            }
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
            Op::Store(b, v) => {
                out[b as usize][i as usize] = fl(v);
                V::None
            }
        };
        scratch.push(v);
    }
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
