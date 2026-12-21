//! Expressions of `--engine=resolved`: each compiles to an `X` -- a typed integer (`typed.rs`),
//! a local slot, a constant, or general `Code` -- so a parent can pick the cheapest form.
//!
//! Subset: literals, locals, paths (consts, function values), unary/binary operators, `as`,
//! indexing, field reads, tuples, arrays, ranges, blocks, `format`/interpolation,
//! `print`/`println`/`eprint`/`eprintln`, calls to user functions and to callable locals.

use super::compile::{block_x, run_all, Cx, E};
use super::fast::{self, Cond, Operand};
use super::island::{self, Island};
use super::typed::{self, small, unbox, I};
use super::{Code, CompiledFn};
use crate::interpreter::engine::{FuncDef, Interpreter};
use crate::interpreter::eval_expr::lead_loc;
use crate::interpreter::error::{semantic, unsupported, R};
use crate::interpreter::int::IntTy;
use crate::interpreter::intrinsics::Intrinsic;
use crate::interpreter::place::{deref_value, strip_refs};
use crate::interpreter::value::*;
use crate::interpreter::vecbody::Retag;
use crate::parser::{BinaryOp, Expression, Literal, Type, UnaryOp};
use crate::source_map::Location;
use std::rc::Rc;

type Loc = Option<&'static Location>;

/// A compiled expression.
pub(super) enum X {
    /// An integer of a statically known `small` width.
    I(I, IntTy),
    /// An untyped local.
    Slot(usize),
    Const(Value),
    V(Code),
    /// Code whose value may be a reference: the walker's `eval_raw` of a method call, a block, or
    /// an island (see `clean` / `keep_guard` for the contexts that follow references).
    R(Code),
}

impl X {
    /// The value as computed (references kept: the contexts where the walker uses `eval_raw`).
    pub(super) fn code(self) -> Code {
        match self {
            X::V(c) | X::R(c) => c,
            X::Slot(s) | X::I(I::Slot(s), _) => Box::new(move |it, b| Ok(it.rstack[b + s].clone())),
            X::Const(v) => Box::new(move |_, _| Ok(v.clone())),
            X::I(I::Const(c), t) => Box::new(move |_, _| Ok(Value::Int(c as i128, t))),
            X::I(I::Code(c), t) => Box::new(move |it, b| Ok(Value::Int(c(it, b)? as i128, t))),
        }
    }

    fn operand(self) -> Operand {
        match self {
            X::Slot(s) | X::I(I::Slot(s), _) => Operand::Slot(s),
            X::Const(v) => Operand::Const(v),
            X::I(I::Const(c), t) => Operand::Const(Value::Int(c as i128, t)),
            X::I(I::Code(c), t) => Operand::Int(c, t),
            X::V(c) => Operand::Code(c),
            r @ X::R(_) => Operand::Code(r.clean().code()),
        }
    }

    pub(super) fn is_raw(&self) -> bool {
        matches!(self, X::R(_))
    }

    /// The walker's `eval`: references are followed.
    pub(super) fn clean(self) -> X {
        match self {
            X::R(c) => X::V(Box::new(move |it, b| strip_refs(c(it, b)?))),
            x => x,
        }
    }

    /// The walker's `eval_keep_guard`: a lock/borrow guard stays a guard, other references are followed.
    fn keep_guard(self) -> X {
        match self {
            X::R(c) => X::V(Box::new(move |it, b| {
                let v = c(it, b)?;
                match &v {
                    Value::Ref(p) if p.guard.is_none() => strip_refs(v),
                    _ => Ok(v),
                }
            })),
            x => x,
        }
    }

    /// Evaluate to a `Value` (call arguments).
    #[inline(always)]
    pub(super) fn eval(&self, it: &mut Interpreter, b: usize) -> R {
        match self {
            X::I(i, t) => Ok(Value::Int(i.get(it, b)? as i128, *t)),
            X::Slot(s) => Ok(it.rstack[b + s].clone()),
            X::Const(v) => Ok(v.clone()),
            X::V(c) | X::R(c) => c(it, b),
        }
    }
}

fn is_cmp(op: BinaryOp) -> bool {
    matches!(op, BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge)
}

/// A condition for `if` / `while`: comparisons (and `&&`/`||`/`!` of them) yield a `bool` directly;
/// anything else must evaluate to a bool.
pub(super) fn cond(cx: &mut Cx, e: E, what: &'static str, deref: bool) -> Option<Cond> {
    match e {
        Expression::Binary { left, op, right, .. } if is_cmp(*op) => {
            let (l, r) = (expr_eval(cx, left)?, expr_eval(cx, right)?);
            Some(match (l, r) {
                (X::I(l, _), X::I(r, _)) => typed::compare(*op, l, r, lead_loc(e))?,
                (l, r) => {
                    let k = match &r {
                        X::Const(Value::Int(k, t)) => Some((*k, *t)),
                        X::I(I::Const(c), t) => Some((*c as i128, *t)),
                        _ => None,
                    };
                    let c = fast::compare(l.operand(), r.operand(), *op, lead_loc(e), what)?;
                    match k {
                        Some(k) => super::method::len_cmp(cx, left, *op, k, lead_loc(e), c),
                        None => c,
                    }
                }
            })
        }
        Expression::Binary { left, op: op @ (BinaryOp::And | BinaryOp::Or), right, .. } if boolish(left) && boolish(right) => {
            let (l, r) = (cond(cx, left, what, deref)?, cond(cx, right, what, deref)?);
            Some(if matches!(op, BinaryOp::And) {
                Box::new(move |it, b| Ok(l(it, b)? && r(it, b)?))
            } else {
                Box::new(move |it, b| Ok(l(it, b)? || r(it, b)?))
            })
        }
        Expression::Unary { op: UnaryOp::Not, operand, .. } if boolish(operand) => {
            let c = cond(cx, operand, what, deref)?;
            Some(Box::new(move |it, b| Ok(!c(it, b)?)))
        }
        _ => Some(fast::general(expr_eval(cx, e)?.code(), what, deref)),
    }
}

/// Always a `bool` when it evaluates (a comparison, or `&&`/`||`/`!` of such).
fn boolish(e: E) -> bool {
    match e {
        Expression::Binary { op, .. } if is_cmp(*op) => true,
        Expression::Binary { left, op: BinaryOp::And | BinaryOp::Or, right, .. } => boolish(left) && boolish(right),
        Expression::Unary { op: UnaryOp::Not, operand, .. } => boolish(operand),
        _ => false,
    }
}

pub(super) fn evals(cx: &mut Cx, list: impl IntoIterator<Item = E>) -> Option<Vec<Code>> {
    list.into_iter().map(|e| Some(expr_eval(cx, e)?.code())).collect()
}

/// A call argument: the walker evaluates it with `eval_keep_guard` (a lock/borrow guard stays a
/// guard; other references are followed).
pub(super) fn expr_arg(cx: &mut Cx, e: E) -> Option<X> {
    if let Expression::Identifier { name, .. } = e {
        if let Some(slot) = cx.local(name).filter(|s| cx.is_boxed(*s)) {
            let name: &'static str = name.as_str();
            return Some(X::V(Box::new(move |it, b| island::read_boxed_arg(it, b + slot, name))));
        }
    }
    if let Some(x) = expr(cx, e) {
        return Some(x.keep_guard());
    }
    let island = Island::new(cx, &super::island::ast_text(&e));
    Some(X::V(Box::new(move |it, b| island.run(it, b, |it| it.eval_keep_guard(e)))))
}

/// `e` where the walker evaluates it with `eval` (references followed, no expected type): lowered
/// when the compiler can, else a walker island.
pub(super) fn expr_eval(cx: &mut Cx, e: E) -> Option<X> {
    if let Some(x) = expr(cx, e) {
        return Some(x.clean());
    }
    let island = Island::new(cx, &super::island::ast_text(&e));
    Some(X::V(Box::new(move |it, b| island.run(it, b, |it| it.eval(e)))))
}

pub(super) fn expr(cx: &mut Cx, e: E) -> Option<X> {
    Some(match e {
        Expression::Closure { parameters, body, .. } => super::closure::create(cx, parameters, body)?,
        Expression::Literal { value, location } => match match value {
            Literal::Int(i) => match cx.it.literal_width(cx.module, location.as_ref()) {
                Some(t) => crate::interpreter::compiled_facts::int_literal(*i, t),
                None => Value::Int(*i as i128, IntTy::Lit),
            },
            Literal::Float(f) => cx.it.float_literal(cx.module, location.as_ref(), *f),
            _ => cx.it.literal(value),
        } {
            Value::Int(v, t) if small(t) && v as i64 as i128 == v => X::I(I::Const(v as i64), t),
            v => X::Const(v),
        },
        Expression::Identifier { name, location } => match cx.local(name) {
            Some(slot) if cx.is_boxed(slot) => {
                let name: &'static str = name.as_str();
                X::V(Box::new(move |it, b| island::read_boxed(it, b + slot, name)))
            }
            Some(slot) => match cx.slot_ty(slot) {
                Some(t) => X::I(I::Slot(slot), t),
                None => X::Slot(slot),
            },
            None => {
                let loc = location.as_ref();
                let name: &'static str = name.as_str();
                X::V(Box::new(move |it, _| {
                    it.mark(loc);
                    strip_refs(it.eval_path_value(name)?)
                }))
            }
        },
        Expression::Binary { left, op, right, .. } if !matches!(op, BinaryOp::And | BinaryOp::Or) => {
            let (l, r) = (expr_eval(cx, left)?, expr_eval(cx, right)?);
            binary(l, *op, r, lead_loc(e))
        }
        Expression::Binary { left, op, right, .. } => {
            let (l, r) = (expr_eval(cx, left)?.code(), expr_eval(cx, right)?.code());
            let is_and = matches!(op, BinaryOp::And);
            X::V(Box::new(move |it, b| match l(it, b)? {
                Value::Bool(x) if x != is_and => Ok(Value::Bool(x)),
                Value::Bool(_) => r(it, b),
                _ => Err(semantic(if is_and { "`&&` needs bool operands" } else { "`||` needs bool operands" })),
            }))
        }
        Expression::Unary { op, operand, location } => {
            if matches!(operand, Expression::Range { .. }) {
                return None;
            }
            if matches!(op, UnaryOp::MutRef) {
                return None;
            }
            // the written literal -9223372036854775808 is the walker's (see eval_expr.rs)
            if matches!(op, UnaryOp::Neg)
                && matches!(operand, Expression::Literal { value: Literal::Int(i64::MIN) | Literal::Wide(170141183460469231731687303715884105728), .. })
            {
                return None;
            }
            let v = expr_eval(cx, operand)?;
            let loc = location.as_ref();
            match (op, v) {
                (UnaryOp::Neg, X::I(i, t)) => X::I(I::Code(typed::negate(i, t, loc)), t),
                // integers are never references: `*x` / `&x` of one is itself
                (UnaryOp::Deref | UnaryOp::Ref, v @ X::I(..)) => v,
                (UnaryOp::Ref, v) => v,
                (UnaryOp::MutRef, _) => return None,
                (op, v) => {
                    let v = v.code();
                    X::V(match op {
                        UnaryOp::Neg => Box::new(move |it, b| {
                            let x = v(it, b)?;
                            it.mark(loc);
                            it.negate(x)
                        }),
                        UnaryOp::Not => Box::new(move |it, b| {
                            let x = v(it, b)?;
                            it.logical_not(x)
                        }),
                        _ => Box::new(move |it, b| deref_value(v(it, b)?)),
                    })
                }
            }
        }
        Expression::Cast { expr: inner, type_, location } => cast(cx, inner, type_, location.as_ref())?,
        Expression::Index { object, index, .. } => {
            let (o, i) = (expr_eval(cx, object)?.code(), expr_eval(cx, index)?.code());
            let loc = lead_loc(e);
            X::V(Box::new(move |it, b| {
                let obj = o(it, b)?;
                let idx = i(it, b)?;
                it.mark(loc);
                it.index_value(&obj, &idx)
            }))
        }
        Expression::FieldAccess { object, field, location } => {
            // `Enum.Variant` / `Type.assoc` spellings resolve as paths in the walker
            if let Expression::Identifier { name, .. } = object {
                cx.local(name)?;
            }
            // a struct local is read in place: only the field is cloned
            let local = match object {
                Expression::Identifier { name, .. } => cx.local(name).filter(|s| cx.slot_ty(*s).is_none()),
                _ => None,
            };
            let o = expr_eval(cx, object)?.code();
            let loc = location.as_ref();
            let field: &'static str = field.as_str();
            // inline cache: the field's position in the last struct read here and the address of its
            // interned name there (a hit compares addresses, a miss compares names)
            let at = FieldCache::default();
            X::V(Box::new(move |it, b| {
                if let Some(s) = local {
                    if let Some(v) = field_in_place(it, b + s, field, &at) {
                        it.mark(loc);
                        return Ok(v);
                    }
                }
                let obj = o(it, b)?;
                it.mark(loc);
                if let Value::Struct(s) = &obj {
                    if let Some(v) = at.pick(s, field) {
                        return Ok(v);
                    }
                }
                it.field_of(&obj, field)
            }))
        }
        Expression::Tuple { elements, .. } => {
            let cs = evals(cx, elements.iter().copied())?;
            X::V(Box::new(move |it, b| Ok(Value::tuple(run_all(it, b, &cs)?))))
        }
        Expression::Array { elements, .. } => {
            let cs = evals(cx, elements.iter().copied())?;
            X::V(Box::new(move |it, b| Ok(Value::vec(run_all(it, b, &cs)?))))
        }
        Expression::Range { start, end, inclusive, .. } => {
            let (s, en) = (expr_eval(cx, start)?.code(), expr_eval(cx, end)?.code());
            X::V(range_code(s, en, *inclusive))
        }
        Expression::Block { statements, is_unsafe: false, .. } => block_x(cx, statements)?,
        Expression::MethodCall { object, method, type_args, arguments, location } => {
            super::method::method_call(cx, e, object, method.as_str(), type_args.as_ref(), arguments, location.as_ref())?
        }
        Expression::MacroInvocation { name, args, is_repeat: false, location, .. } if name == "format" => {
            let cs = evals(cx, args.iter().copied())?;
            let loc = location.as_ref();
            // a template of bare `{}`s: split once here, joined with each argument's display
            let pieces = match args.first() {
                Some(Expression::Literal { value: crate::parser::Literal::String(t), .. }) => crate::interpreter::format::plain_template(t, args.len() - 1),
                _ => None,
            };
            X::V(Box::new(move |it, b| {
                it.mark(loc);
                if let Some(pieces) = pieces.as_ref().filter(|_| !it.fast_off("fmt")) {
                    let mut out = String::new();
                    super::strfast::append_plain(it, b, pieces, &cs[1..], &mut out)?;
                    it.fast.fmt += 1;
                    return Ok(Value::str(out));
                }
                let vals = run_all(it, b, &cs)?;
                Ok(Value::str(it.format_args(&vals)?))
            }))
        }
        Expression::Call { function, arguments, location } => call(cx, e, function, arguments, location.as_ref())?,
        // the walker's construction (declaration order, coercions, `..base`), compiled fields
        Expression::StructLiteral { name, fields, location } => X::V(super::literal::struct_literal(cx, name.as_str(), fields.as_slice(), location.as_ref())?),
        _ => return None,
    })
}

/// `l op r` (not `&&`/`||`): typed when both sides are typed integers.
fn binary(l: X, op: BinaryOp, r: X, loc: Loc) -> X {
    match (l, r) {
        (X::I(l, lt), X::I(r, rt)) if is_cmp(op) => {
            let c = typed::compare(op, l, r, loc).expect("comparison");
            let _ = (lt, rt);
            X::V(Box::new(move |it, b| Ok(Value::Bool(c(it, b)?))))
        }
        (X::I(l, lt), X::I(r, rt)) => match typed::arith(op, l, lt, r, rt, loc) {
            Some((c, t)) => X::I(I::Code(c), t),
            None => unreachable!("every non-logical, non-comparison operator is an integer operator"),
        },
        (l, r) => X::V(fast::binary(l.operand(), r.operand(), op, loc)),
    }
}

/// `start..end` / `start..=end` as a value.
pub(super) fn range_code(s: Code, en: Code, inclusive: bool) -> Code {
    Box::new(move |it, b| {
        let x = s(it, b)?;
        let y = en(it, b)?;
        match (&x, &y) {
            (Value::Int(a, at), Value::Int(c, ct)) => Ok(Value::range(*a, if inclusive { *c + 1 } else { *c }, IntTy::unify(*at, *ct))),
            (Value::Char(a), Value::Char(c)) => {
                let hi = if inclusive { *c as u32 + 1 } else { *c as u32 };
                Ok(Value::vec((*a as u32..hi).filter_map(char::from_u32).map(Value::Char).collect()))
            }
            _ => Err(unsupported("range over non-integer values")),
        }
    })
}

/// `e as T`: a `small` integer target is typed (`cast` always yields that width or fails).
fn cast(cx: &mut Cx, inner: E, ty: &'static Type, loc: Loc) -> Option<X> {
    let target = IntTy::from_type(ty).filter(|t| small(*t));
    Some(match (expr_eval(cx, inner)?, target) {
        (X::I(i, _), Some(t)) => X::I(
            I::Code(Box::new(move |it, b| {
                let x = i.get(it, b)?;
                it.mark(loc);
                Ok(t.wrap(x as i128) as i64)
            })),
            t,
        ),
        (v, Some(t)) => {
            let v = v.code();
            X::I(
                I::Code(Box::new(move |it, b| {
                    let x = v(it, b)?;
                    it.mark(loc);
                    unbox(it.cast(x, ty)?, t)
                })),
                t,
            )
        }
        (v, None) => {
            let v = v.code();
            X::V(Box::new(move |it, b| {
                let x = v(it, b)?;
                it.mark(loc);
                it.cast(x, ty)
            }))
        }
    })
}

fn call(cx: &mut Cx, e: E, function: E, arguments: &'static [(Option<String>, E)], loc: Loc) -> Option<X> {
    let Expression::Identifier { name, location: callee, .. } = function else { return None };
    // a call is located at its callee's name, as the walker marks it (a backtrace's call site)
    let loc = callee.as_ref().or(loc);
    if arguments.iter().any(|(label, _)| label.is_some()) {
        return None;
    }
    let arg_exprs = || arguments.iter().map(|(_, e)| *e);
    // a callable local (closure or function value)
    if let Some(slot) = cx.local(name) {
        if cx.is_boxed(slot) {
            return None;
        }
        // `edit place` through a closure or function value: the callee gets the place, as a named call does
        let cs: Vec<Code> = arg_exprs()
            .map(|e| match e {
                Expression::Unary {
                    op: UnaryOp::MutRef,
                    operand,
                    ..
                } if Interpreter::is_place_expr(operand) => super::place::arg(cx, operand),
                _ => Some(expr_arg(cx, e)?.code()),
            })
            .collect::<Option<_>>()?;
        return Some(X::V(Box::new(move |it, b| {
            it.mark(loc);
            let f = it.rstack[b + slot].clone();
            let args = run_all(it, b, &cs)?;
            strip_refs(it.call_value(&f, args)?)
        })));
    }
    // a module function (shadows intrinsics, as in the walker)
    if let Some(f) = cx.it.modules[cx.module].funcs.get(name.as_str()).cloned() {
        // a parameter the callee mutates gets the place its argument resolves to (`place::arg`), as `eval_args` does
        let mutated = cx.it.param_mutation(&f);
        let places = mutated.iter().any(|m| *m);
        if (places && cx.it.fast_off("placeargs")) || !f.type_params.is_empty() || f.params.first().is_some_and(|p| p.name == "self") {
            return None;
        }
        // `edit place` lends the place to an `edit` parameter (one the callee changes); any other `edit` argument, or
        // one given to a parameter the callee leaves alone, runs in the walker (`eval_args`)
        let lends = |i: usize, e: &'static Expression<'static>| {
            !matches!(
                e,
                Expression::Unary {
                    op: UnaryOp::MutRef,
                    ..
                }
            ) || (mutated.get(i).copied().unwrap_or(false)
                && !std::ptr::eq(Interpreter::edit_arg(e), e))
        };
        if !arg_exprs().enumerate().all(|(i, e)| lends(i, e)) {
            return None;
        }
        let args: Vec<X> = arg_exprs()
            .map(Interpreter::edit_arg)
            .enumerate()
            .map(|(i, e)| match mutated.get(i) {
                Some(true) if Interpreter::is_place_expr(e) && !cx.it.is_const_rooted(cx.module, e, &|n| cx.local(n).is_some()) => Some(X::V(super::place::arg(cx, e)?)),
                _ => {
                    let to = if mutated.get(i).copied().unwrap_or(false) || cx.it.fast_off("vecretag") {
                        None
                    } else {
                        f.params.get(i).and_then(|p| vec_retag(&p.type_))
                    };
                    match (to, e) {
                        (Some(to), Expression::Identifier { name, .. }) if cx.local(name).is_some() => {
                            let slot = cx.local(name)?;
                            let boxed = cx.is_boxed(slot);
                            let x = expr_arg(cx, e)?;
                            match (x, boxed) {
                                (X::Slot(s), false) => Some(retag_arg(s, to)),
                                (x, true) => Some(retag_boxed_arg(slot, x, to)),
                                (x, _) => Some(x),
                            }
                        }
                        _ => expr_arg(cx, e),
                    }
                }
            })
            .collect::<Option<_>>()?;
        if places {
            cx.it.fast.placeargs += 1;
        }
        let ret = f.ret.and_then(IntTy::from_type).filter(|t| small(*t) && !f.is_async && !f.is_extern);
        let widths = args.iter().map(|a| if let X::I(_, u) = a { Some(*u) } else { None }).collect();
        let site = Rc::new(Site { f, args, widths, target: std::cell::OnceCell::new() });
        // `WJ_JIT_INLINE_STEP`: a recorded call is registered with its site, so machine code calls (or inlines)
        // exactly the function this closure calls (`osr::CallReg`); a small-integer result included (a pure helper,
        // `jit/inline_pure.rs`; the statement consumers require no return value)
        if cx.it.jit_inline_step && cx.recording() {
            cx.reg.record_call(e, super::osr::CallReg { site: site.clone(), loc });
        }
        return Some(match ret {
            Some(t) => X::I(
                I::Code(Box::new(move |it, b| {
                    it.mark(loc);
                    match site.target(it) {
                        Some((c, bound)) => {
                            let base = fill_frame(it, b, c, &site.args)?;
                            it.run_compiled_int(&site.f, c, base, t, *bound)
                        }
                        None => unbox(site.walk(it, b)?, t),
                    }
                })),
                t,
            ),
            None => X::V(Box::new(move |it, b| site.call(it, b, loc))),
        });
    }
    if cx.it.modules[cx.module].imports.contains_key(name.as_str()) {
        return None;
    }
    let intr = Intrinsic::from_call_name(name)?;
    if !matches!(intr, Intrinsic::Print | Intrinsic::Println | Intrinsic::Eprint | Intrinsic::Eprintln) {
        return None;
    }
    let cs = evals(cx, arg_exprs())?;
    Some(X::V(Box::new(move |it, b| {
        it.mark(loc);
        let vals = run_all(it, b, &cs)?;
        let mut s = match vals.len() {
            0 => String::new(),
            1 => it.display_string(&vals[0])?,
            _ => it.format_args(&vals)?,
        };
        if intr.appends_newline() {
            s.push('\n');
        }
        if intr.writes_to_stderr() {
            it.write_err(&s);
        } else {
            it.write_out(&s);
        }
        Ok(Value::Unit)
    })))
}

/// `Vec<f64>`, `Vec<float>`, `Vec<int>` and the other integer widths: the parameter types `retag_arg` serves.
pub(crate) fn vec_retag(t: &Type) -> Option<Retag> {
    let inner = match t {
        Type::Vec(inner) => &**inner,
        Type::Parameterized(n, args) if n == "Vec" && args.len() == 1 => &args[0],
        _ => return None,
    };
    if type_is_float(inner) == Some(FloatTy::F64) {
        return Some(Retag::F64);
    }
    match inner {
        Type::Reference(_) | Type::MutableReference(_) => None,
        _ => IntTy::from_type(inner).map(Retag::Int),
    }
}

/// The argument `v` (a plain local) of a `Vec<f64>` parameter. Binding the parameter coerces a vector whose
/// first element is an untyped float literal by rebuilding it, so a local filled with `push(1.0)` was rebuilt
/// at every call (O(n) each). Retag the LOCAL once instead: its slot gets a body with the same bits tagged
/// `f64`, which `coerce` then passes through. Soundness: `docs/design/interp-soundness/vecretag.md`.
fn retag_arg(s: usize, to: Retag) -> X {
    X::V(Box::new(move |it, b| {
        if let Value::Vec(rc) = &it.rstack[b + s] {
            if let Some(body) = rc.retagged(to) {
                it.fast.vecretag += 1;
                it.rstack[b + s] = Value::Vec(Rc::new(body));
            }
        }
        Ok(it.rstack[b + s].clone())
    }))
}

/// `retag_arg` for a boxed local: the retag is made in its walker cell (only when the cell holds the vector itself,
/// not a reference to another place), then the argument is read as `read_boxed_arg` reads it.
fn retag_boxed_arg(slot: usize, read: X, to: Retag) -> X {
    let read = read.code();
    X::V(Box::new(move |it, b| {
        let new = match &it.rstack[b + slot] {
            Value::Ref(p) if p.path.is_empty() => match &*p.slot.borrow() {
                Value::Vec(rc) => rc.retagged(to),
                _ => None,
            },
            _ => None,
        };
        if let (Some(body), Value::Ref(p)) = (new, &it.rstack[b + slot]) {
            it.fast.vecretag += 1;
            *p.slot.borrow_mut() = Value::Vec(Rc::new(body));
        }
        read(it, b)
    }))
}

/// A call site of a module function (shared with the registry, `osr::CallReg`, when machine code may call it).
pub(crate) struct Site {
    pub(crate) f: Rc<FuncDef>,
    args: Vec<X>,
    /// Static width of each argument (`None`: not a typed integer).
    widths: Vec<Option<IntTy>>,
    /// The callee's compiled form, looked up on first call (it may be the function being compiled),
    /// and whether these arguments always arrive with the declared widths (no binding needed).
    target: std::cell::OnceCell<Option<(Rc<CompiledFn>, bool)>>,
}

impl Site {
    #[inline(always)]
    fn target(&self, it: &mut Interpreter) -> Option<&(Rc<CompiledFn>, bool)> {
        self.target
            .get_or_init(|| {
                let f = &self.f;
                let c = if it.engine_resolved && !f.is_extern && !f.is_async { it.compiled_for(f)? } else { return None };
                let bound = self.widths.len() == c.params.len() && self.widths.iter().zip(&c.param_int).all(|(w, p)| w.is_some() && w == p);
                Some((c, bound))
            })
            .as_ref()
    }

    /// The call, as its closure makes it: mark the call site, open the callee's frame with the arguments (left to
    /// right) and run its compiled body, or the walker's call when it is not compiled. The one code path of a call
    /// whose result is not a small integer, for the closure engine and for machine code (`jit/rt.rs::call_unit`).
    #[inline(always)]
    pub(crate) fn call(&self, it: &mut Interpreter, b: usize, loc: Loc) -> R {
        it.mark(loc);
        match self.target(it) {
            Some((c, bound)) => {
                let base = fill_frame(it, b, c, &self.args)?;
                it.run_compiled_at(&self.f, c, base, *bound)
            }
            None => self.walk(it, b),
        }
    }

    /// The walker's call (the callee is not compiled).
    fn walk(&self, it: &mut Interpreter, b: usize) -> R {
        let vals = self.args.iter().map(|a| a.eval(it, b)).collect::<R<Vec<_>>>()?;
        it.call_func_g(&self.f, vals, None, &[], None)
    }
}

/// Open the callee's frame on `rstack`: the arguments are evaluated left to right (all of them, as
/// in the walker) and pushed as its first slots (the parameters), then the other slots are added.
/// Calls made while evaluating an argument use (and release) the stack above. Returns the base.
#[inline(always)]
fn fill_frame(it: &mut Interpreter, b: usize, c: &CompiledFn, args: &[X]) -> R<usize> {
    let base = it.rstack.len();
    let np = c.params.len();
    for (k, a) in args.iter().enumerate() {
        match a.eval(it, b) {
            Ok(v) if k < np => it.rstack.push(v),
            Ok(_) => {}
            Err(e) => {
                it.rstack.truncate(base);
                return Err(e);
            }
        }
    }
    it.rstack.resize(base + c.nslots, Value::Unit);
    Ok(base)
}

/// `local.field` without cloning the struct: the local's slot (or, boxed, its walker slot) holds a
/// struct with that field. `None`: anything else (the general path reads the local and projects).
#[inline]
fn field_in_place(it: &Interpreter, i: usize, field: &str, at: &FieldCache) -> Option<Value> {
    match &it.rstack[i] {
        Value::Struct(s) => at.pick(s, field),
        Value::Ref(p) if p.path.is_empty() => match &*p.slot.try_borrow().ok()? {
            Value::Struct(s) => at.pick(s, field),
            _ => None,
        },
        _ => None,
    }
}

/// A field read site's cache: position and interned name of the field last found (kept alive, so
/// the same name object means the same field).
#[derive(Default)]
struct FieldCache(std::cell::RefCell<(usize, Option<Rc<str>>)>);

impl FieldCache {
    #[inline]
    fn pick(&self, s: &StructVal, field: &str) -> Option<Value> {
        {
            let c = self.0.borrow();
            if let (Some((n, v)), Some(id)) = (s.fields.get(c.0), &c.1) {
                if Rc::ptr_eq(n, id) {
                    return Some(v.clone());
                }
            }
        }
        let k = s.fields.iter().position(|(n, _)| &**n == field)?;
        *self.0.borrow_mut() = (k, Some(s.fields[k].0.clone()));
        Some(s.fields[k].1.clone())
    }
}
