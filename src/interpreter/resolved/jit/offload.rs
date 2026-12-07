//! GPU offload, rung A0 (`private-docs/design/interp-gpu-offload.md` §2, §3.3, §4.1, §8): which counted loops qualify
//! for a GPU kernel, at f32 and at f64. Nothing here launches anything; A1 lowers the kernel IR recorded here.
//!
//! A loop is analysed once per classification of its locals, right after the CPU unit was compiled for that
//! classification (`osr.rs::unit_for`), so the decision is cached per (site, classification) on the unit's entry
//! (§4.3). The decision is either an eligible kernel (its kernel IR, §4.1, and the entry guards it needs) or a refusal
//! naming the rule of §2.1 that failed (E1..E11) with the reason. `WJ_JIT_DEBUG` prints one line per decision:
//!
//! ```text
//! [gpu] loop main.wj:41 -> offload(f32) vecs=x:r,y:rw ops=load,uni,mul,load,add,store guards=packed(x),...
//! [gpu] loop main.wj:47 -> refuse(E7): `out` is written at [i] and read at [i-1] (a dependence across iterations)
//! ```
//!
//! Decided by declaration, never by spelling. Vectors and scalars by their classification (`kinds::Class`, what the
//! CPU unit is compiled for); float literals by the solver's literal widths (`float_literal_at`); casts by the declared
//! target type; float operations by the receiver's float type and the operation's id (`FMethod`, the CPU unit's own
//! dispatch, `lower_expr.rs::method`); calls by the function the closure compiler resolved (`Reg::call`, a `FuncDef`),
//! whose body must be effect-free by construction (`let`s and a tail over its parameters, no call, no store, no macro,
//! no mutated parameter). A user `fn sqrt` is therefore user code, never the intrinsic, and an effectful helper with a
//! harmless name is refused for its effect.
//!
//! The device (`DeviceCaps`) is not probed yet: the dump assumes a device without native f64 (Metal, WebGPU), unless
//! `WJ_GPU_DEVICE=f64` (a diagnostics switch: it changes only the dump) names one that has it. An eligible f64 kernel
//! on a device without f64 is refused under E3 by `admit`.
//!
//! Test-only mutants (debug builds, `WJ_JIT_MUTANT`): `gpunoe7` drops the E7 check (a prefix sum is admitted),
//! `gpuanyf64` ignores the device's f64 feature (an f64 kernel is admitted on a device without it), `gpuspelling`
//! takes a call by its spelling (a user `fn sqrt` becomes the intrinsic). `tests/gpu_offload_a0_test.rs` kills each.

use super::kinds::{mutant, Class, Elem, Ty};
use super::lower::{Plan, E, S};
use crate::interpreter::engine::{FuncDef, Interpreter};
use crate::interpreter::int::IntTy;
use crate::interpreter::resolved::osr::{OsrSite, Reg};
use crate::interpreter::value::{type_is_float, FloatTy, Value};
use crate::parser::{BinaryOp, CompoundOp, Expression, Literal, Pattern, Statement, Type, UnaryOp};
use std::rc::Rc;

/// The eligibility rules of design §2.1. E10 and E11 are decided at entry in A0 (`Guard::Bounds`, `Guard::Unique`).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rule {
    /// A counted loop with invariant bounds.
    E1,
    /// The CPU unit compiled, with no closure-run statement and nothing that clears views.
    E2,
    /// One float width; packed float vectors; scalars of that width, bool or the counter; no f32/f64 cast.
    E3,
    /// Only the admitted float operations (§5.3).
    E4,
    /// Calls only to pure, non-recursive helpers, inlined.
    E5,
    /// Stores only to `w[i]`; no local outside the loop is assigned.
    E6,
    /// A written vector is read only at `[i]`.
    E7,
    /// No value carried from one iteration to the next.
    E8,
    /// No break, return, `?`, int arithmetic beyond `i + c`, float-to-int cast.
    E9,
    /// Bounds proven at entry (a guard, `Guard::Bounds`).
    E10,
    /// Unique ownership and no aliasing at entry (a guard, `Guard::Unique`).
    E11,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Width {
    F32,
    F64,
}

impl Width {
    fn of(t: FloatTy) -> Option<Width> {
        match t {
            FloatTy::F32 => Some(Width::F32),
            FloatTy::F64 => Some(Width::F64),
            FloatTy::Lit => None, // an untyped literal adopts the other operand's width, as on the CPU
        }
    }
    fn name(self) -> &'static str {
        match self {
            Width::F32 => "f32",
            Width::F64 => "f64",
        }
    }
}

/// A kernel IR value: the index of the op that defines it (one SSA list per lane, §4.1).
pub(crate) type R = usize;

/// One kernel IR operation. Every float result is followed by a lane guard in A1 (§5.5), which reads the operands.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    /// `vecs[v][i + off]`, a float.
    Load(usize, i64),
    /// `vecs[v][i + off]`, an `i32`/`u32`.
    LoadInt(usize, i64),
    /// A loop-invariant float, int or bool local (a uniform).
    Uniform(&'static str),
    UniformInt(&'static str),
    UniformBool(&'static str),
    /// `vecs[v].len()`.
    Len(usize),
    Const(f64),
    IntConst(i128),
    BoolConst(bool),
    /// `i + c`, as an int.
    Counter(i64),
    /// `(i + c) as F`.
    Lane(i64),
    F(FOp, R, Option<R>),
    Cmp(BinaryOp, R, R),
    Not(R),
    And(R, R),
    Or(R, R),
    Select(R, R, R),
    /// `vecs[v][i] = value`.
    Store(usize, R),
}

/// The admitted float operations (§5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FOp {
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

/// The float methods of a float-typed receiver, by id; anything else (transcendentals, `powf`, `powi`, `mul_add`,
/// `hypot`, ...) is refused under E4.
fn float_method(name: &str) -> Option<(FOp, usize)> {
    Some(match name {
        "sqrt" => (FOp::Sqrt, 0),
        "abs" => (FOp::Abs, 0),
        "floor" => (FOp::Floor, 0),
        "ceil" => (FOp::Ceil, 0),
        "trunc" => (FOp::Trunc, 0),
        "round" => (FOp::Round, 0),
        "min" => (FOp::Min, 1),
        "max" => (FOp::Max, 1),
        "copysign" => (FOp::Copysign, 1),
        _ => return None,
    })
}

#[allow(dead_code)] // A1 binds by element type
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VElem {
    Float(Width),
    Int(IntTy),
}

/// A vector the loop names.
#[derive(Clone, Debug)]
pub(crate) struct VecUse {
    pub(crate) name: &'static str,
    pub(crate) elem: VElem,
    pub(crate) written: bool,
    /// The offsets `c` of its reads `v[i + c]`.
    pub(crate) reads: Vec<i64>,
}

/// What must hold when the loop is entered, checked by the host before a launch (A1); a failed guard runs the loop on
/// the CPU.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Guard {
    /// `vecs[v]` is a packed vector (`VecBody::Packed`) of its element type.
    Packed(usize),
    /// E10: `lo + min >= 0` and `hi - 1 + max < vecs[v].len()`.
    Bounds(usize, i64, i64),
    /// E11: a written vector is uniquely owned and aliases no other vector of the loop.
    Unique(usize),
    /// E1 limits: `hi - lo < 2^31`, and every vector fits a storage binding.
    Trip,
    /// `(i + c) as f32` is exact: `abs(i) <= 2^24` over the range.
    LaneExact24,
    /// `sqrt` at f32: the device passed the exhaustive check (§5.4).
    Sqrt32,
    /// `floor`/`ceil`/`trunc` at f32: the device passed the exhaustive unary check.
    Round32,
    /// The device reports `SHADER_F64` and passed the f64 contract probe.
    F64,
}

/// An eligible loop's kernel.
#[derive(Clone, Debug)]
pub(crate) struct Kernel {
    pub(crate) width: Width,
    pub(crate) vecs: Vec<VecUse>,
    pub(crate) ops: Vec<Op>,
    pub(crate) guards: Vec<Guard>,
}

/// The per-loop decision record (per site and classification).
#[derive(Clone, Debug)]
pub(crate) enum Decision {
    Eligible(Kernel),
    Refused(Rule, String),
}

/// What a device offers (A1 probes it; A0 takes it from the dump's switch).
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeviceCaps {
    pub(crate) f64: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Verdict {
    Offload(Width),
    Refuse(Rule, String),
}

/// The decision on a device: an f64 kernel needs native f64 (`ignore_f64`: test-only mutant `gpuanyf64`).
pub(crate) fn admit(d: &Decision, caps: &DeviceCaps, ignore_f64: bool) -> Verdict {
    match d {
        Decision::Refused(r, why) => Verdict::Refuse(*r, why.clone()),
        Decision::Eligible(k) if k.width == Width::F64 && !caps.f64 && !ignore_f64 => {
            Verdict::Refuse(Rule::E3, "an f64 kernel, and the device has no native f64 (SHADER_F64 and the f64 probe); the CPU runs it".into())
        }
        Decision::Eligible(k) => Verdict::Offload(k.width),
    }
}

/// The decision for `site` under classification `sig` (`refs`: the loop's locals; `cpu`: the CPU unit compiled for
/// the same classification, or why not), printed under `WJ_JIT_DEBUG`.
pub(crate) fn decide(it: &mut Interpreter, site: &OsrSite, reg: &Reg, refs: &[(&'static str, usize)], sig: &[Class], cpu: Result<&Plan, &str>) -> Decision {
    let d = match analyze(it, site, reg, refs, sig) {
        Err((r, why)) => Decision::Refused(r, why),
        Ok(k) => match cpu {
            Err(why) => Decision::Refused(Rule::E2, format!("the CPU unit is refused: {why}")),
            Ok(p) if !p.stmts.is_empty() => Decision::Refused(Rule::E2, "the CPU unit runs a statement as closure code".into()),
            Ok(_) => Decision::Eligible(k),
        },
    };
    if it.jit_debug {
        let caps = DeviceCaps { f64: crate::debug_env::equals("WJ_GPU_DEVICE", "f64") };
        eprintln!("[gpu] loop {} -> {}", at(site), line(&d, &admit(&d, &caps, mutant(it, "gpuanyf64"))));
    }
    d
}

fn at(site: &OsrSite) -> String {
    let (Statement::While { condition: head, .. } | Statement::For { iterable: head, .. }) = site.stmt else { return String::new() };
    crate::interpreter::eval_expr::expr_loc(head).map(|l| format!("{}:{}", l.file.display(), l.line)).unwrap_or_default()
}

/// The dump's verdict text.
fn line(d: &Decision, v: &Verdict) -> String {
    match (d, v) {
        (_, Verdict::Refuse(r, why)) => format!("refuse({r:?}): {why}"),
        (Decision::Eligible(k), Verdict::Offload(w)) => {
            let vecs: Vec<String> = k.vecs.iter().map(|v| format!("{}:{}{}", v.name, if v.reads.is_empty() { "" } else { "r" }, if v.written { "w" } else { "" })).collect();
            let ops: Vec<&str> = k.ops.iter().map(mnemonic).collect();
            let guards: Vec<String> = k.guards.iter().map(|g| guard_text(g, &k.vecs)).collect();
            format!("offload({}) vecs={} ops={} guards={}", w.name(), vecs.join(","), ops.join(","), guards.join(","))
        }
        (Decision::Refused(..), Verdict::Offload(_)) => unreachable!("a refused loop is never admitted"),
    }
}

fn mnemonic(o: &Op) -> &'static str {
    match o {
        Op::Load(..) => "load",
        Op::LoadInt(..) => "loadint",
        Op::Uniform(_) | Op::UniformInt(_) | Op::UniformBool(_) => "uni",
        Op::Len(_) => "len",
        Op::Const(_) | Op::IntConst(_) | Op::BoolConst(_) => "const",
        Op::Counter(_) => "counter",
        Op::Lane(_) => "lane",
        Op::F(f, ..) => match f {
            FOp::Add => "add",
            FOp::Sub => "sub",
            FOp::Mul => "mul",
            FOp::Div => "div",
            FOp::Neg => "neg",
            FOp::Abs => "abs",
            FOp::Sqrt => "sqrt",
            FOp::Floor => "floor",
            FOp::Ceil => "ceil",
            FOp::Trunc => "trunc",
            FOp::Round => "round",
            FOp::Min => "min",
            FOp::Max => "max",
            FOp::Copysign => "copysign",
        },
        Op::Cmp(..) => "cmp",
        Op::Not(_) => "not",
        Op::And(..) => "and",
        Op::Or(..) => "or",
        Op::Select(..) => "select",
        Op::Store(..) => "store",
    }
}

fn guard_text(g: &Guard, vecs: &[VecUse]) -> String {
    match g {
        Guard::Packed(v) => format!("packed({})", vecs[*v].name),
        Guard::Bounds(v, lo, hi) => format!("bounds({}[{lo:+}..{hi:+}])", vecs[*v].name),
        Guard::Unique(v) => format!("unique({})", vecs[*v].name),
        Guard::Trip => "trip".into(),
        Guard::LaneExact24 => "lane24".into(),
        Guard::Sqrt32 => "sqrt32".into(),
        Guard::Round32 => "round32".into(),
        Guard::F64 => "f64".into(),
    }
}

type Res<T> = Result<T, (Rule, String)>;

fn no<T>(r: Rule, why: impl Into<String>) -> Res<T> {
    Err((r, why.into()))
}

/// A value in a lane.
#[derive(Clone, Copy, Debug)]
enum V {
    F(R),
    B(R),
    /// The counter plus a constant.
    Ind(i64),
    /// An int value that is not an index (an invariant, a length, an int vector element).
    Int(R),
    /// An int literal (an index offset, or a float operand the CPU converts).
    IntC(i128),
}

/// The lanes still running at a statement (`continue` retires some).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Live {
    All,
    P(R),
    Dead,
}

struct An<'a> {
    it: &'a mut Interpreter,
    reg: &'a Reg,
    outer: Vec<(&'static str, Class)>,
    counter: &'static str,
    /// Lane locals, innermost last; an inlined callee sees only the scopes from `frame` on.
    scopes: Vec<Vec<(&'static str, V)>>,
    frame: Option<usize>,
    width: Option<Width>,
    vecs: Vec<VecUse>,
    ops: Vec<Op>,
    guards: Vec<Guard>,
    live: Live,
    /// A written vector's current lane value at `[i]` (a read after a store sees the store).
    cur: Vec<(usize, R)>,
}

/// Rules E1 and E3..E9 on the loop's syntax and its locals' classification, building the kernel IR on the way.
fn analyze(it: &mut Interpreter, site: &OsrSite, reg: &Reg, refs: &[(&'static str, usize)], sig: &[Class]) -> Res<Kernel> {
    if site.body.is_some() {
        return no(Rule::E1, "a function unit (A0 analyses loop units)");
    }
    let outer: Vec<(&'static str, Class)> = refs.iter().zip(sig).map(|((n, _), c)| (*n, c.clone())).collect();
    let (counter, lo, hi, body): (&'static str, Option<E>, E, &'static [S]) = match site.stmt {
        Statement::For { pattern, iterable, body, .. } => {
            let Expression::Range { start, end, .. } = iterable else { return no(Rule::E1, "a `for` over something other than a range") };
            let Pattern::Identifier(n) = pattern else { return no(Rule::E1, "a range `for` whose pattern is not a name") };
            let Some(Class::Scalar(Ty::Int(_))) = sig.last() else { return no(Rule::E1, "no integer counter") };
            (n.as_str(), Some(*start), *end, &body[..])
        }
        Statement::While { condition, body, .. } => {
            let Expression::Binary { left: Expression::Identifier { name, .. }, op: BinaryOp::Lt, right, .. } = condition else {
                return no(Rule::E1, "a `while` whose condition is not `i < bound`");
            };
            let Some((last, rest)) = body.split_last() else { return no(Rule::E1, "an empty `while`") };
            if !is_step(last, name) {
                return no(Rule::E1, format!("the body does not end with `{name} += 1`"));
            }
            if !matches!(outer.iter().find(|(n, _)| *n == name.as_str()), Some((_, Class::Scalar(Ty::Int(_))))) {
                return no(Rule::E1, format!("`{name}` is not an integer local"));
            }
            (name.as_str(), None, *right, rest)
        }
        _ => return no(Rule::E1, "not a `for` over a range or a counted `while`"),
    };
    let mut a = An { it, reg, outer, counter, scopes: Vec::new(), frame: None, width: None, vecs: Vec::new(), ops: Vec::new(), guards: Vec::new(), live: Live::All, cur: Vec::new() };
    for b in lo.into_iter().chain([hi]) {
        a.bound(b)?;
    }
    a.block(body)?;
    a.finish()
}

/// `name += 1` or `name = name + 1`.
fn is_step(s: S, name: &str) -> bool {
    let one = |e: E| matches!(e, Expression::Literal { value: Literal::Int(1), .. });
    match s {
        Statement::Assignment { target: Expression::Identifier { name: t, .. }, value, compound_op: Some(CompoundOp::Add), .. } => t == name && one(value),
        Statement::Assignment { target: Expression::Identifier { name: t, .. }, value: Expression::Binary { left: Expression::Identifier { name: l, .. }, op: BinaryOp::Add, right, .. }, compound_op: None, .. } => {
            t == name && l == name && one(right)
        }
        _ => false,
    }
}

/// Does `e` name `n`?
fn mentions(e: E, n: &str) -> bool {
    match e {
        Expression::Identifier { name, .. } => name == n,
        Expression::Binary { left, right, .. } | Expression::Index { object: left, index: right, .. } => mentions(left, n) || mentions(right, n),
        Expression::Unary { operand: x, .. } | Expression::Cast { expr: x, .. } | Expression::FieldAccess { object: x, .. } => mentions(x, n),
        Expression::MethodCall { object, arguments, .. } => mentions(object, n) || arguments.iter().any(|(_, a)| mentions(a, n)),
        Expression::Call { arguments, .. } => arguments.iter().any(|(_, a)| mentions(a, n)),
        _ => false,
    }
}

impl An<'_> {
    fn op(&mut self, o: Op) -> R {
        self.ops.push(o);
        self.ops.len() - 1
    }

    fn unify(&mut self, w: Width) -> Res<()> {
        match self.width {
            Some(k) if k != w => no(Rule::E3, format!("mixes {} and {} (one float width per kernel)", k.name(), w.name())),
            _ => {
                self.width = Some(w);
                Ok(())
            }
        }
    }

    fn outer_class(&self, n: &str) -> Option<Class> {
        self.outer.iter().find(|(m, _)| *m == n).map(|(_, c)| c.clone())
    }

    /// A loop bound: built from int literals, int locals the loop does not assign (E6 refuses any assignment) and
    /// vector lengths (E2 refuses anything that resizes).
    fn bound(&mut self, e: E) -> Res<()> {
        match e {
            Expression::Literal { value: Literal::Int(_) | Literal::IntSuffixed(..), .. } => Ok(()),
            Expression::Identifier { name, .. } if name != self.counter && matches!(self.outer_class(name), Some(Class::Scalar(Ty::Int(_)))) => Ok(()),
            Expression::MethodCall { object: Expression::Identifier { name, .. }, method, arguments, .. }
                if method == "len" && arguments.is_empty() && matches!(self.outer_class(name), Some(Class::Vec(_))) =>
            {
                Ok(())
            }
            Expression::Binary { left, op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul, right, .. } => {
                self.bound(left)?;
                self.bound(right)
            }
            Expression::Cast { expr, .. } => self.bound(expr),
            _ => no(Rule::E1, "a loop bound that is not provably invariant (int literals, int locals and vector lengths)"),
        }
    }

    fn block(&mut self, list: &'static [S]) -> Res<()> {
        self.scopes.push(Vec::new());
        let r = (|| {
            for s in list {
                if self.live == Live::Dead {
                    break; // after a `continue`
                }
                self.stmt(s)?;
            }
            Ok(())
        })();
        self.scopes.pop();
        r
    }

    fn stmt(&mut self, s: S) -> Res<()> {
        match s {
            Statement::Let { pattern: Pattern::Identifier(n), type_, value, else_block: None, .. } => {
                let v = self.expr(value)?;
                if let (Some(t), V::F(_)) = (type_.as_ref().and_then(type_is_float), v) {
                    if let Some(w) = Width::of(t) {
                        self.unify(w)?;
                    }
                }
                self.scopes.last_mut().expect("a block scope").push((n.as_str(), v));
                Ok(())
            }
            Statement::Let { .. } => no(Rule::E9, "a `let` with a pattern or an `else`"),
            Statement::Assignment { target, value, compound_op, .. } => self.assign(target, value, *compound_op),
            Statement::Expression { expr, .. } => match expr {
                Expression::MethodCall { object: Expression::Identifier { name, .. }, method, .. } if matches!(self.outer_class(name), Some(Class::Vec(_))) => {
                    no(Rule::E2, format!("`{name}.{method}(..)` can move or resize the vector (it clears the CPU unit's views)"))
                }
                Expression::Call { .. } | Expression::MacroInvocation { .. } => self.expr(expr).and_then(|_| no(Rule::E5, "a call statement (its value is unused, so it runs for an effect)")),
                _ => no(Rule::E9, "an expression statement"),
            },
            Statement::If { condition, then_block, else_block, .. } => self.branch(condition, then_block, else_block.as_deref()),
            Statement::Continue { label: None, .. } => {
                self.live = Live::Dead;
                Ok(())
            }
            Statement::Continue { .. } => no(Rule::E9, "a labelled `continue`"),
            Statement::Break { .. } => no(Rule::E9, "a `break`"),
            Statement::Return { .. } => no(Rule::E9, "a `return`"),
            Statement::While { .. } | Statement::For { .. } | Statement::Loop { .. } => no(Rule::E1, "a nested loop (one counted loop per kernel)"),
            Statement::Match { .. } => no(Rule::E9, "a `match`"),
            _ => no(Rule::E9, "a statement outside the kernel subset"),
        }
    }

    fn and_live(&mut self, c: R) -> Live {
        match self.live {
            Live::All => Live::P(c),
            Live::P(p) => Live::P(self.op(Op::And(p, c))),
            Live::Dead => Live::Dead,
        }
    }

    /// `if`/`else` as predication: each branch runs under its condition; a branch that `continue`s retires its lanes.
    fn branch(&mut self, condition: E, then_block: &'static [S], else_block: Option<&'static [S]>) -> Res<()> {
        let V::B(c) = self.expr(condition)? else { return no(Rule::E9, "an `if` whose condition is not a bool") };
        let before = self.live;
        let nc = self.op(Op::Not(c));
        let then_in = self.and_live(c);
        self.live = then_in;
        self.block(then_block)?;
        let then_out = self.live;
        self.live = before;
        let else_in = self.and_live(nc);
        self.live = else_in;
        if let Some(b) = else_block {
            self.block(b)?;
        }
        let else_out = self.live;
        self.live = match (then_out, else_out) {
            _ if then_out == then_in && else_out == else_in => before,
            (Live::Dead, Live::Dead) => Live::Dead,
            (Live::Dead, x) | (x, Live::Dead) => x,
            (Live::P(a), Live::P(b)) => Live::P(self.op(Op::Or(a, b))),
            _ => before,
        };
        Ok(())
    }

    /// The predicated new value of a place whose old value is `old`.
    fn under_live(&mut self, new: R, old: impl FnOnce(&mut Self) -> R) -> R {
        match self.live {
            Live::P(p) => {
                let o = old(self);
                self.op(Op::Select(p, new, o))
            }
            _ => new,
        }
    }

    fn assign(&mut self, target: E, value: E, compound: Option<CompoundOp>) -> Res<()> {
        match target {
            Expression::Index { object, index, .. } => {
                let Expression::Identifier { name, .. } = object else { return no(Rule::E3, "a store into a nested container") };
                let v = self.vec(name)?;
                match self.offset(index) {
                    Some(0) => {}
                    Some(c) => return no(Rule::E6, format!("a store to `{name}[i{c:+}]`, not `{name}[i]`")),
                    None => return no(Rule::E6, format!("a store to `{name}` at a computed index (a scatter)")),
                }
                let VElem::Float(_) = self.vecs[v].elem else { return no(Rule::E6, format!("a store into `{name}`, a vector of ints")) };
                let rhs = self.float(value, "a stored value")?;
                let new = match compound {
                    None => rhs,
                    Some(op) => {
                        let old = self.load(v, 0);
                        self.fbin(compound_op(op)?, old, rhs)
                    }
                };
                let val = self.under_live(new, |a| a.load(v, 0));
                self.op(Op::Store(v, val));
                self.vecs[v].written = true;
                self.cur.retain(|(w, _)| *w != v);
                self.cur.push((v, val));
                Ok(())
            }
            Expression::Identifier { name, .. } => {
                if name == self.counter {
                    return no(Rule::E1, format!("the counter `{name}` is assigned in the body"));
                }
                if let Some((s, j)) = self.local_at(name) {
                    let V::F(old) = self.scopes[s][j].1 else { return no(Rule::E9, format!("an assignment to `{name}`, a local that is not a float")) };
                    let rhs = self.float(value, "an assigned value")?;
                    let new = match compound {
                        None => rhs,
                        Some(op) => self.fbin(compound_op(op)?, old, rhs),
                    };
                    let val = self.under_live(new, |_| old);
                    self.scopes[s][j].1 = V::F(val);
                    return Ok(());
                }
                if self.frame.is_some() {
                    return no(Rule::E5, format!("the callee assigns `{name}`"));
                }
                if compound.is_some() || mentions(value, name) {
                    return no(Rule::E8, format!("`{name}` carries a value from one iteration to the next (a reduction or recurrence)"));
                }
                no(Rule::E6, format!("assigns `{name}`, a local outside the loop"))
            }
            Expression::FieldAccess { .. } => no(Rule::E3, "a store into a struct field (an array of structs, not a packed vector)"),
            _ => no(Rule::E6, "a store to a place other than `w[i]`"),
        }
    }

    /// `(scope, index)` of a lane local visible here.
    fn local_at(&self, n: &str) -> Option<(usize, usize)> {
        let from = self.frame.unwrap_or(0);
        (from..self.scopes.len()).rev().find_map(|s| self.scopes[s].iter().rposition(|(m, _)| *m == n).map(|j| (s, j)))
    }

    /// `c` when `e` is the counter plus the constant `c` (an index).
    fn offset(&self, e: E) -> Option<i64> {
        match e {
            Expression::Identifier { name, .. } => match self.local_at(name) {
                Some((s, j)) => match self.scopes[s][j].1 {
                    V::Ind(c) => Some(c),
                    _ => None,
                },
                None if name == self.counter && self.frame.is_none() => Some(0),
                None => None,
            },
            Expression::Binary { left, op: op @ (BinaryOp::Add | BinaryOp::Sub), right, .. } => match (self.offset(left), int_lit(right), int_lit(left), self.offset(right)) {
                (Some(c), Some(k), _, _) => Some(if *op == BinaryOp::Add { c.checked_add(k)? } else { c.checked_sub(k)? }),
                (_, _, Some(k), Some(c)) if *op == BinaryOp::Add => c.checked_add(k),
                _ => None,
            },
            Expression::Cast { expr, type_, .. } if type_is_float(type_).is_none() => self.offset(expr),
            _ => None,
        }
    }

    /// The vector `name` (registered on first use, with its `Packed` guard).
    fn vec(&mut self, name: &'static str) -> Res<usize> {
        if self.frame.is_some() {
            return no(Rule::E5, format!("the callee reads `{name}`, not one of its parameters"));
        }
        if let Some(v) = self.vecs.iter().position(|u| u.name == name) {
            return Ok(v);
        }
        let elem = match self.outer_class(name) {
            Some(Class::Vec(Elem::Scalar(Ty::Flt(t)))) => {
                let w = Width::of(t).unwrap_or(Width::F64);
                self.unify(w)?;
                VElem::Float(w)
            }
            Some(Class::Vec(Elem::Scalar(Ty::Int(t @ (IntTy::I32 | IntTy::U32))))) => VElem::Int(t),
            Some(Class::Vec(Elem::Scalar(t))) => return no(Rule::E3, format!("`{name}` is a vector of {t:?} (only f32/f64 vectors, and i32/u32 to read)")),
            Some(Class::Vec(Elem::Struct(s))) => return no(Rule::E3, format!("`{name}` is a vector of `{}` structs (an array of structs, not packed)", s.name)),
            Some(Class::Vec(Elem::Unknown)) => return no(Rule::E3, format!("`{name}` was empty at entry (its element type is unknown)")),
            Some(_) => return no(Rule::E3, format!("`{name}` is not a vector")),
            None => return no(Rule::E3, format!("`{name}` is not a local of the loop")),
        };
        self.vecs.push(VecUse { name, elem, written: false, reads: Vec::new() });
        let v = self.vecs.len() - 1;
        self.guards.push(Guard::Packed(v));
        Ok(v)
    }

    /// `vecs[v][i + c]`, the current lane value for a written vector at `[i]`.
    fn load(&mut self, v: usize, c: i64) -> R {
        self.vecs[v].reads.push(c);
        if c == 0 {
            if let Some((_, r)) = self.cur.iter().find(|(w, _)| *w == v) {
                return *r;
            }
        }
        match self.vecs[v].elem {
            VElem::Float(_) => self.op(Op::Load(v, c)),
            VElem::Int(_) => self.op(Op::LoadInt(v, c)),
        }
    }

    fn fbin(&mut self, f: FOp, a: R, b: R) -> R {
        self.op(Op::F(f, a, Some(b)))
    }

    /// `e` as a float lane value (an int literal converts, as on the CPU).
    fn float(&mut self, e: E, what: &str) -> Res<R> {
        match self.expr(e)? {
            V::F(r) => Ok(r),
            V::IntC(k) => Ok(self.op(Op::Const(k as f64))),
            _ => no(Rule::E3, format!("{what} is not a float")),
        }
    }

    /// An int operand of a comparison.
    fn int(&mut self, v: V) -> Option<R> {
        Some(match v {
            V::Ind(c) => self.op(Op::Counter(c)),
            V::Int(r) => r,
            V::IntC(k) => self.op(Op::IntConst(k)),
            _ => return None,
        })
    }

    fn expr(&mut self, e: E) -> Res<V> {
        match e {
            Expression::Literal { value, location } => match value {
                Literal::Float(f) => {
                    let r = self.op(Op::Const(*f));
                    // the solver's width for this literal: f32, or untyped (it adopts the kernel's width)
                    if let Value::Float(x, FloatTy::F32) = self.it.float_literal_at(location.as_ref(), *f) {
                        self.ops[r] = Op::Const(x);
                        self.unify(Width::F32)?;
                    }
                    Ok(V::F(r))
                }
                Literal::Int(k) => Ok(V::IntC(*k as i128)),
                Literal::IntSuffixed(k, _) => Ok(V::IntC(*k as i128)),
                Literal::Bool(b) => Ok(V::B(self.op(Op::BoolConst(*b)))),
                _ => no(Rule::E3, "a literal that is not a number or a bool"),
            },
            Expression::Identifier { name, .. } => self.name(name),
            Expression::Index { object, index, .. } => {
                let Expression::Identifier { name, .. } = object else { return no(Rule::E3, "an index into a nested container") };
                let v = self.vec(name)?;
                let Some(c) = self.offset(index) else { return no(Rule::E9, format!("a read of `{name}` at a computed index (a gather; only `i + c`)")) };
                let r = self.load(v, c);
                Ok(match self.vecs[v].elem {
                    VElem::Float(_) => V::F(r),
                    VElem::Int(_) => V::Int(r),
                })
            }
            Expression::Binary { left, op, right, .. } => self.binary(left, *op, right),
            Expression::Unary { op, operand, .. } => match (op, self.expr(operand)?) {
                (UnaryOp::Neg, V::F(r)) => Ok(V::F(self.op(Op::F(FOp::Neg, r, None)))),
                (UnaryOp::Neg, V::IntC(k)) => Ok(V::IntC(-k)),
                (UnaryOp::Not, V::B(r)) => Ok(V::B(self.op(Op::Not(r)))),
                _ => no(Rule::E9, "a unary operation outside the kernel subset"),
            },
            Expression::Cast { expr, type_, .. } => self.cast(expr, type_),
            Expression::MethodCall { object, method, arguments, .. } => self.method(object, method, arguments),
            Expression::Call { function, arguments, .. } => self.call(e, function, arguments),
            Expression::MacroInvocation { .. } => no(Rule::E5, "a macro (it has an effect or allocates)"),
            Expression::FieldAccess { .. } => no(Rule::E3, "a struct field (an array of structs, not a packed vector)"),
            Expression::TryOp { .. } => no(Rule::E9, "a `?`"),
            _ => no(Rule::E9, "an expression outside the kernel subset"),
        }
    }

    fn name(&mut self, name: &'static str) -> Res<V> {
        if let Some((s, j)) = self.local_at(name) {
            return Ok(self.scopes[s][j].1);
        }
        if self.frame.is_some() {
            return no(Rule::E5, format!("the callee reads `{name}`, not one of its parameters"));
        }
        if name == self.counter {
            return Ok(V::Ind(0));
        }
        match self.outer_class(name) {
            Some(Class::Scalar(Ty::Flt(t))) => {
                if let Some(w) = Width::of(t) {
                    self.unify(w)?;
                }
                Ok(V::F(self.op(Op::Uniform(name))))
            }
            Some(Class::Scalar(Ty::Int(_))) => Ok(V::Int(self.op(Op::UniformInt(name)))),
            Some(Class::Scalar(Ty::Bool)) => Ok(V::B(self.op(Op::UniformBool(name)))),
            Some(Class::Vec(_)) => no(Rule::E3, format!("the vector `{name}` used as a value")),
            Some(_) => no(Rule::E3, format!("`{name}` is a struct, map or opaque value (not a float, bool or packed vector)")),
            None => no(Rule::E3, format!("`{name}` is not a local of the loop")),
        }
    }

    fn binary(&mut self, left: E, op: BinaryOp, right: E) -> Res<V> {
        let (l, r) = (self.expr(left)?, self.expr(right)?);
        match op {
            BinaryOp::And | BinaryOp::Or => match (l, r) {
                (V::B(a), V::B(b)) => Ok(V::B(self.op(if op == BinaryOp::And { Op::And(a, b) } else { Op::Or(a, b) }))),
                _ => no(Rule::E9, "`&&`/`||` on non-bools"),
            },
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let pair = match (l, r) {
                    (V::F(a), V::F(b)) => Some((a, b)),
                    (V::F(a), V::IntC(k)) => Some((a, self.op(Op::Const(k as f64)))),
                    (V::IntC(k), V::F(b)) => Some((self.op(Op::Const(k as f64)), b)),
                    (V::B(a), V::B(b)) => Some((a, b)),
                    (V::F(_) | V::B(_), _) | (_, V::F(_) | V::B(_)) => None,
                    (x, y) => match (self.int(x), self.int(y)) {
                        (Some(a), Some(b)) => Some((a, b)),
                        _ => None,
                    },
                };
                match pair {
                    Some((a, b)) => Ok(V::B(self.op(Op::Cmp(op, a, b)))),
                    None => no(Rule::E9, "a comparison of mismatched operands"),
                }
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                let f = match op {
                    BinaryOp::Add => FOp::Add,
                    BinaryOp::Sub => FOp::Sub,
                    BinaryOp::Mul => FOp::Mul,
                    _ => FOp::Div,
                };
                match (l, r) {
                    (V::F(a), V::F(b)) => Ok(V::F(self.fbin(f, a, b))),
                    (V::F(a), V::IntC(k)) => {
                        let b = self.op(Op::Const(k as f64));
                        Ok(V::F(self.fbin(f, a, b)))
                    }
                    (V::IntC(k), V::F(b)) => {
                        let a = self.op(Op::Const(k as f64));
                        Ok(V::F(self.fbin(f, a, b)))
                    }
                    (V::Ind(c), V::IntC(k)) if matches!(op, BinaryOp::Add | BinaryOp::Sub) => {
                        let k = i64::try_from(k).map_err(|_| (Rule::E9, "an index offset out of range".to_string()))?;
                        Ok(V::Ind(if op == BinaryOp::Add { c + k } else { c - k }))
                    }
                    (V::IntC(k), V::Ind(c)) if op == BinaryOp::Add => {
                        let k = i64::try_from(k).map_err(|_| (Rule::E9, "an index offset out of range".to_string()))?;
                        Ok(V::Ind(c + k))
                    }
                    (V::IntC(a), V::IntC(b)) if op != BinaryOp::Div => Ok(V::IntC(match op {
                        BinaryOp::Add => a + b,
                        BinaryOp::Sub => a - b,
                        _ => a * b,
                    })),
                    (V::F(_), _) | (_, V::F(_)) => no(Rule::E3, "a float combined with a non-float"),
                    _ => no(Rule::E9, "int arithmetic beyond the counter plus a constant"),
                }
            }
            BinaryOp::Mod => match (l, r) {
                (V::F(_), _) | (_, V::F(_)) => no(Rule::E4, "float `%` is not an admitted operation"),
                _ => no(Rule::E9, "int `%`"),
            },
            _ => no(Rule::E9, "a bit operation"),
        }
    }

    fn cast(&mut self, expr: E, type_: &Type) -> Res<V> {
        let v = self.expr(expr)?;
        match (type_is_float(type_), v) {
            (Some(t), V::Ind(c)) => {
                let w = Width::of(t).unwrap_or(Width::F64);
                self.unify(w)?;
                if w == Width::F32 {
                    self.guards.push(Guard::LaneExact24);
                }
                Ok(V::F(self.op(Op::Lane(c))))
            }
            (Some(t), V::F(r)) => {
                let w = Width::of(t).unwrap_or(Width::F64);
                match self.width {
                    Some(k) if k != w => no(Rule::E3, format!("a cast between {} and {}", k.name(), w.name())),
                    _ => {
                        self.unify(w)?;
                        Ok(V::F(r))
                    }
                }
            }
            (Some(_), V::IntC(k)) => Ok(V::F(self.op(Op::Const(k as f64)))),
            (Some(_), _) => no(Rule::E9, "an int value converted to float (only the counter converts exactly)"),
            (None, V::F(_)) => no(Rule::E9, "a float-to-int cast"),
            (None, v @ (V::Ind(_) | V::IntC(_) | V::Int(_))) => Ok(v),
            (None, _) => no(Rule::E9, "a cast outside the kernel subset"),
        }
    }

    fn method(&mut self, object: E, method: &str, arguments: &'static [(Option<String>, E)]) -> Res<V> {
        if let Expression::Identifier { name, .. } = object {
            if self.frame.is_none() && self.local_at(name).is_none() && matches!(self.outer_class(name), Some(Class::Vec(_))) {
                if method == "len" && arguments.is_empty() {
                    let v = self.vec(name)?;
                    return Ok(V::Int(self.op(Op::Len(v))));
                }
                return no(Rule::E2, format!("`{name}.{method}(..)` can move or resize the vector (it clears the CPU unit's views)"));
            }
        }
        let V::F(x) = self.expr(object)? else { return no(Rule::E9, format!("`.{method}()` on a value that is not a float")) };
        let Some((f, arity)) = float_method(method) else { return no(Rule::E4, format!("`.{method}()` is not an admitted float operation (transcendental, fused or rounding-unsafe; §5.3)")) };
        if arguments.len() != arity {
            return no(Rule::E4, format!("`.{method}()` with {} arguments", arguments.len()));
        }
        self.guard_for(f);
        let y = match arguments.first() {
            Some((_, a)) => Some(self.float(a, "a float method's argument")?),
            None => None,
        };
        Ok(V::F(self.op(Op::F(f, x, y))))
    }

    /// The per-device check an operation relies on (§5.4).
    fn guard_for(&mut self, f: FOp) {
        let g = match f {
            FOp::Sqrt => Guard::Sqrt32,
            FOp::Floor | FOp::Ceil | FOp::Trunc => Guard::Round32,
            _ => return,
        };
        if !self.guards.contains(&g) {
            self.guards.push(g);
        }
    }

    /// A call: the function the closure compiler resolved, inlined when pure by construction (E5).
    fn call(&mut self, e: E, function: E, arguments: &'static [(Option<String>, E)]) -> Res<V> {
        if self.frame.is_some() {
            return no(Rule::E5, "the callee calls a function (v1 inlines leaf helpers only, so no recursion)");
        }
        // test-only mutant `gpuspelling`: a call spelled like a float method is taken for that method
        if let (Expression::Identifier { name, .. }, true) = (function, mutant(self.it, "gpuspelling")) {
            if let (Some((f, 0)), [(_, a)]) = (float_method(name), arguments) {
                let x = self.float(a, "an argument")?;
                self.guard_for(f);
                return Ok(V::F(self.op(Op::F(f, x, None))));
            }
        }
        let Some(c) = self.reg.call(e) else { return no(Rule::E5, "not a call of a module function the closure compiler resolved (a builtin, an intrinsic or a local)") };
        let f = c.site.f.clone();
        self.inline(&f, arguments)
    }

    fn inline(&mut self, f: &Rc<FuncDef>, arguments: &'static [(Option<String>, E)]) -> Res<V> {
        if !f.type_params.is_empty() || f.is_async || f.is_extern || f.self_ty.is_some() || !f.decorators.is_empty() {
            return no(Rule::E5, "the callee is generic, async, extern, decorated or a method");
        }
        if f.params.len() != arguments.len() || arguments.iter().any(|(l, _)| l.is_some()) {
            return no(Rule::E5, "arity or a labelled argument");
        }
        if self.it.param_mutation(f).iter().any(|m| *m) {
            return no(Rule::E5, "the callee mutates a parameter");
        }
        let ret = f.ret.ok_or((Rule::E5, "the callee returns nothing (it runs for an effect)".to_string()))?;
        let mut bound = Vec::new();
        for (p, (_, a)) in f.params.iter().zip(arguments) {
            if !matches!(p.pattern, None | Some(Pattern::Identifier(_))) {
                return no(Rule::E5, "a parameter that is not a plain name");
            }
            let v = match (type_is_float(&p.type_), &p.type_) {
                (Some(t), _) => {
                    if let Some(w) = Width::of(t) {
                        self.unify(w)?;
                    }
                    V::F(self.float(a, "an argument")?)
                }
                (None, Type::Bool) => match self.expr(a)? {
                    b @ V::B(_) => b,
                    _ => return no(Rule::E5, "a bool parameter given a non-bool"),
                },
                _ => return no(Rule::E5, format!("the callee's parameter `{}` is not a float or a bool", p.name)),
            };
            bound.push((p.name.as_str(), v));
        }
        let Some((tail, lets)) = f.body.split_last() else { return no(Rule::E5, "an empty callee") };
        let saved = (self.frame, self.live);
        let base = self.scopes.len();
        self.frame = Some(base);
        self.scopes.push(bound);
        let r = (|| {
            for s in lets {
                match s {
                    Statement::Let { .. } => self.stmt(s)?,
                    Statement::Expression { expr, .. } => {
                        self.expr(expr)?;
                        return no(Rule::E5, "the callee has an expression statement (it runs for an effect)");
                    }
                    _ => return no(Rule::E5, "the callee has a statement other than `let` (a store, a loop or control flow)"),
                }
            }
            match tail {
                Statement::Expression { expr, .. } | Statement::Return { value: Some(expr), .. } => self.expr(expr),
                _ => no(Rule::E5, "the callee does not end with a value"),
            }
        })();
        self.scopes.truncate(base);
        self.frame = saved.0;
        self.live = saved.1;
        let v = r?;
        match (type_is_float(ret), &ret, v) {
            (Some(t), _, V::F(_)) => {
                if let Some(w) = Width::of(t) {
                    self.unify(w)?;
                }
                Ok(v)
            }
            (Some(_), _, V::IntC(k)) => Ok(V::F(self.op(Op::Const(k as f64)))),
            (None, Type::Bool, V::B(_)) => Ok(v),
            _ => no(Rule::E5, "the callee's return type is not a float or a bool"),
        }
    }

    /// The kernel, after the whole body: E6 (it stores), E7, and the entry guards.
    fn finish(mut self) -> Res<Kernel> {
        if !self.vecs.iter().any(|v| v.written) {
            return no(Rule::E6, "the loop stores into no float vector");
        }
        if !mutant(self.it, "gpunoe7") {
            for v in self.vecs.iter().filter(|v| v.written) {
                if let Some(c) = v.reads.iter().find(|c| **c != 0) {
                    return no(Rule::E7, format!("`{}` is written at [i] and read at [i{c:+}] (a dependence across iterations)", v.name));
                }
            }
        }
        let width = self.width.unwrap_or(Width::F64);
        for (v, u) in self.vecs.iter().enumerate() {
            let lo = u.reads.iter().copied().chain(u.written.then_some(0)).min().unwrap_or(0);
            let hi = u.reads.iter().copied().chain(u.written.then_some(0)).max().unwrap_or(0);
            if !u.reads.is_empty() || u.written {
                self.guards.push(Guard::Bounds(v, lo, hi));
            }
            if u.written {
                self.guards.push(Guard::Unique(v));
            }
        }
        self.guards.push(Guard::Trip);
        if width == Width::F64 {
            self.guards.push(Guard::F64);
            self.guards.retain(|g| !matches!(g, Guard::Sqrt32 | Guard::Round32 | Guard::LaneExact24)); // f64: residual-corrected and bit-exact (§5.4)
        }
        Ok(Kernel { width, vecs: self.vecs, ops: self.ops, guards: self.guards })
    }
}

fn int_lit(e: E) -> Option<i64> {
    match e {
        Expression::Literal { value: Literal::Int(k) | Literal::IntSuffixed(k, _), .. } => Some(*k),
        _ => None,
    }
}

fn compound_op(op: CompoundOp) -> Res<FOp> {
    Ok(match op {
        CompoundOp::Add => FOp::Add,
        CompoundOp::Sub => FOp::Sub,
        CompoundOp::Mul => FOp::Mul,
        CompoundOp::Div => FOp::Div,
        CompoundOp::Mod => return no(Rule::E4, "float `%=` is not an admitted operation"),
        _ => return no(Rule::E9, "a bit operation"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel(width: Width) -> Decision {
        let vecs = vec![VecUse { name: "y", elem: VElem::Float(width), written: true, reads: vec![0] }];
        Decision::Eligible(Kernel { width, vecs, ops: vec![Op::Load(0, 0), Op::Store(0, 0)], guards: vec![Guard::Packed(0)] })
    }

    #[test]
    fn an_f64_kernel_needs_a_device_with_native_f64() {
        let none = DeviceCaps { f64: false };
        let has = DeviceCaps { f64: true };
        assert!(matches!(admit(&kernel(Width::F64), &none, false), Verdict::Refuse(Rule::E3, _)));
        assert_eq!(admit(&kernel(Width::F64), &has, false), Verdict::Offload(Width::F64));
        // the mutant `gpuanyf64` admits it anyway: the check is what refuses it
        assert_eq!(admit(&kernel(Width::F64), &none, true), Verdict::Offload(Width::F64));
    }

    #[test]
    fn an_f32_kernel_runs_on_any_device() {
        assert_eq!(admit(&kernel(Width::F32), &DeviceCaps { f64: false }, false), Verdict::Offload(Width::F32));
        assert_eq!(admit(&kernel(Width::F32), &DeviceCaps { f64: true }, false), Verdict::Offload(Width::F32));
    }

    #[test]
    fn a_refusal_keeps_its_rule_on_every_device() {
        let d = Decision::Refused(Rule::E7, "x".into());
        for f64 in [false, true] {
            assert_eq!(admit(&d, &DeviceCaps { f64 }, true), Verdict::Refuse(Rule::E7, "x".into()));
        }
    }

    #[test]
    fn the_float_method_table_admits_only_section_5_3() {
        for m in ["sqrt", "abs", "floor", "ceil", "trunc", "round", "min", "max", "copysign"] {
            assert!(float_method(m).is_some(), "{m}");
        }
        for m in ["sin", "cos", "powf", "powi", "mul_add", "hypot", "exp", "ln", "to_degrees", "to_radians"] {
            assert!(float_method(m).is_none(), "{m}");
        }
    }
}
