//! Writing loops as index loops (stage 1 of docs/design/interp-for-in-mut.md; soundness note
//! docs/design/interp-soundness/for-mut-lower.md). Off by default: `wj run --for-mut-lower` or `WJ_FOR_MUT_LOWER=1`
//! turns it on (resolved engine only; the walker keeps the write-back loop, which is the oracle).
//!
//! A loop `for p in mut v { body }` whose body passes the scan below is compiled as
//!
//! ```text
//! { let #n = v.len(); let mut #i = 0; while #i < #n { body[p.path := v[#i].path]; #i += 1 } }
//! ```
//!
//! built once per loop statement from the loop's own AST nodes (`v` is the iterable's operand, every `p.a.b` becomes
//! `v[#i].a.b`; the names starting with `#` cannot be written in source). It is the `while` form the machine-code
//! loops already compile with row views (`v[i].pos.x`), so nothing new is needed below this file. Counter
//! `forwbdirect` counts the loops run this way; `forwb` keeps counting the write-back loops.
//!
//! **What is accepted** (anything else keeps the write-back loop, unchanged), all decided from declarations and the
//! syntax tree, never from a name's spelling:
//!
//! - the pattern is one identifier `p`; `v` is a local or parameter whose declared type is `Vec<S>` (or a reference
//!   to it) for a struct `S` without type parameters;
//! - every statement of the body is `p.f.. = e`, `p.f.. += e`, `p.f.. -= e` or `p.f.. *= e` whose field path has a
//!   declared float type (`f32` or `f64`) through `S`'s declaration;
//! - `e` is built only from float literals, such field paths of the same width, unboxed locals declared with that
//!   width (an unboxed slot never holds a reference, `interp-soundness/declared-type-guards.md` guard 3), unary `-`
//!   and binary `+`, `-`, `*`.
//!
//! So the body never uses `p` whole, never names `v` (WJ0202 already forbids it), declares nothing (no shadowing of
//! `p`, `v` or the hidden names), has no `break`, `continue` or `return`, and contains no operation that can fail:
//! float `+`, `-`, `*` never fail (`ops::float_binary`), and nothing calls, indexes, divides or overflows. A turn
//! that cannot fail is the one case where "work on a copy and store it back" and "work on the element" are the same
//! program (the note's section 2).

use super::compile::{block, Cx, E};
use super::Code;
use crate::interpreter::value::{type_is_float, FloatTy};
use crate::parser::{BinaryOp, CompoundOp, Expression, Literal, Pattern, Statement, Type, UnaryOp};

type S = &'static Statement<'static>;

/// Hidden names of the lowered loop (not writable in source).
const LEN: &str = "#formut_n";
const IDX: &str = "#formut_i";

/// Test-only mutants (debug builds, `WJ_JIT_MUTANT=<name>`): one rule of the scan is left out so the gates can show
/// they would catch it.
fn mutant(cx: &Cx, name: &str) -> bool {
    cx.it.mutant(name)
}

/// The loop as an index loop, or `None` (the caller compiles the write-back loop as before).
pub(super) fn lower(cx: &mut Cx, s: S, pattern: &'static Pattern<'static>, place: E, body: &'static [S], label: Option<&'static str>) -> Option<Code> {
    if !cx.it.for_mut_lower || cx.it.fast_off("forwbdirect") {
        return None;
    }
    let p = match pattern {
        Pattern::Identifier(n) | Pattern::MutBinding(n) => n.as_str(),
        _ => return None,
    };
    let Expression::Identifier { name: v, .. } = place else { return None };
    let slot = cx.local(v)?;
    let elem = element_struct(cx, cx.decl_ty(slot)?)?;
    let scan = Scan { p, v: v.as_str(), elem };
    if !body.iter().all(|st| scan.stmt(cx, st)) {
        return None;
    }
    let short = mutant(cx, "formutbound");
    // built once per statement (the AST lives for the whole run; the fixpoint compiles a function more than once)
    let list = *cx.it.for_mut_lowered.entry(s as *const _ as usize).or_insert_with(|| build(s, p, place, body, label, short));
    let code = block(cx, list)?;
    Some(Box::new(move |it, b| {
        it.fast.forwbdirect += 1;
        code(it, b)
    }))
}

/// The struct the declared type `Vec<S>` (or `&mut Vec<S>`) holds: a struct declaration with named fields.
fn element_struct(cx: &Cx, t: &Type) -> Option<String> {
    let inner = match cx.it.resolve_alias(t) {
        Type::Reference(i) | Type::MutableReference(i) => cx.it.resolve_alias(i),
        t => t,
    };
    let e = match inner {
        Type::Vec(e) => &**e,
        Type::Parameterized(n, a) if n == "Vec" && a.len() == 1 => &a[0],
        _ => return None,
    };
    match cx.it.resolve_alias(e) {
        Type::Custom(n) if cx.it.structs.get(n.as_str()).is_some_and(|d| !d.tuple) => Some(n.clone()),
        _ => None,
    }
}

struct Scan<'a> {
    p: &'a str,
    v: &'a str,
    elem: String,
}

impl Scan<'_> {
    fn stmt(&self, cx: &Cx, s: S) -> bool {
        match s {
            Statement::Assignment { target, value, compound_op, .. } => {
                // test-only mutant `formutwhole`: a whole-variable assignment `p = x` is accepted (and left as it is)
                if mutant(cx, "formutwhole") && matches!(target, Expression::Identifier { name, .. } if name == self.p) {
                    return true;
                }
                // test-only mutant `formutother`: an assignment to a place that is not a field path of `p` is
                // accepted (indexing another collection can fail after the turn's earlier stores)
                if mutant(cx, "formutother") && !self.rooted_at_p(target) {
                    return true;
                }
                // test-only mutant `formutfault`: any assignment to a field path of `p` is accepted, whatever its
                // types and operators (integer arithmetic can trap after the turn's earlier stores)
                if mutant(cx, "formutfault") && self.rooted_at_p(target) {
                    return true;
                }
                if !matches!(compound_op, None | Some(CompoundOp::Add | CompoundOp::Sub | CompoundOp::Mul)) {
                    return false;
                }
                match self.path_ty(cx, target) {
                    Some(w) => self.float_expr(cx, value, w),
                    None => false,
                }
            }
            // test-only mutant `formutshadow`: a `let` is accepted and the field paths after it are still rewritten
            Statement::Let { pattern: Pattern::Identifier(_), else_block: None, .. } if mutant(cx, "formutshadow") => true,
            // test-only mutant `formutexit`: a `continue` is accepted (the lowered loop's step is skipped)
            Statement::Continue { label: None, .. } if mutant(cx, "formutexit") => true,
            // test-only mutant `formutnest`: a nested loop is accepted without rewriting its body
            Statement::For { .. } if mutant(cx, "formutnest") => true,
            _ => false,
        }
    }

    fn rooted_at_p(&self, e: E) -> bool {
        match e {
            Expression::FieldAccess { object, .. } => self.rooted_at_p(object),
            Expression::Identifier { name, .. } => name == self.p,
            _ => false,
        }
    }

    /// The float width of a field path `p.a.b` through the element struct's declaration.
    fn path_ty(&self, cx: &Cx, e: E) -> Option<FloatTy> {
        let t = self.field_type(cx, e)?;
        plain_float(cx, &t)
    }

    /// The declared type of the field path `e` rooted at `p`; `None` when `e` is not one.
    fn field_type(&self, cx: &Cx, e: E) -> Option<Type> {
        let Expression::FieldAccess { object, field, .. } = e else { return None };
        let owner: String = match object {
            Expression::Identifier { name, .. } if name == self.p => self.elem.clone(),
            Expression::FieldAccess { .. } => match cx.it.resolve_alias(&self.field_type(cx, object)?) {
                Type::Custom(n) => n.clone(),
                _ => return None,
            },
            _ => return None,
        };
        let def = cx.it.structs.get(owner.as_str()).filter(|d| !d.tuple)?;
        def.fields.iter().find(|(n, _)| *n == field.as_str()).map(|(_, t)| t.clone())
    }

    /// Is `e` a float expression of width `w` that cannot fail?
    fn float_expr(&self, cx: &Cx, e: E, w: FloatTy) -> bool {
        match e {
            Expression::Literal { value: Literal::Float(_), .. } => true,
            Expression::FieldAccess { .. } => self.path_ty(cx, e) == Some(w),
            Expression::Identifier { name, .. } => {
                if name == self.p || name == self.v {
                    return false;
                }
                let Some(slot) = cx.local(name) else { return false };
                // test-only mutant `formutlocal`: any local is accepted (one without a declared float type can hold
                // an integer, and mixed arithmetic fails)
                if mutant(cx, "formutlocal") {
                    return true;
                }
                !cx.is_boxed(slot) && cx.decl_ty(slot).and_then(|t| plain_float(cx, t)) == Some(w)
            }
            Expression::Unary { op: UnaryOp::Neg, operand, .. } => self.float_expr(cx, operand, w),
            Expression::Binary { left, op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul, right, .. } => {
                self.float_expr(cx, left, w) && self.float_expr(cx, right, w)
            }
            _ => false,
        }
    }
}

/// `f32` or `f64` itself (not a reference to one).
fn plain_float(cx: &Cx, t: &Type) -> Option<FloatTy> {
    match cx.it.resolve_alias(t) {
        Type::Reference(_) | Type::MutableReference(_) => None,
        t => type_is_float(t),
    }
}

fn alloc<T>(x: T) -> &'static T {
    Box::leak(Box::new(x))
}

/// The lowered statement list (see the module docs).
fn build(s: S, p: &'static str, place: E, body: &'static [S], label: Option<&'static str>, short: bool) -> &'static [S] {
    let at = s.location();
    let ident = |n: &str| -> E { alloc(Expression::Identifier { name: n.to_string(), location: at.clone() }) };
    let len: S = alloc(Statement::Let {
        pattern: Pattern::Identifier(LEN.to_string()),
        mutable: false,
        type_: None,
        value: alloc(Expression::MethodCall { object: place, method: "len".to_string(), type_args: None, arguments: Vec::new(), location: at.clone() }),
        else_block: None,
        location: at.clone(),
    });
    let idx: S = alloc(Statement::Let {
        pattern: Pattern::Identifier(IDX.to_string()),
        mutable: true,
        type_: None,
        value: alloc(Expression::Literal { value: Literal::Int(0), location: at.clone() }),
        else_block: None,
        location: at.clone(),
    });
    let row: E = alloc(Expression::Index { object: place, index: ident(IDX), location: at.clone() });
    let mut stmts: Vec<S> = body.iter().map(|st| rewrite_stmt(st, p, row)).collect();
    stmts.push(alloc(Statement::Assignment {
        target: ident(IDX),
        value: alloc(Expression::Literal { value: Literal::Int(1), location: at.clone() }),
        compound_op: Some(CompoundOp::Add),
        location: at.clone(),
    }));
    let mut left = ident(IDX);
    if short {
        left = alloc(Expression::Binary { left, op: BinaryOp::Add, right: alloc(Expression::Literal { value: Literal::Int(1), location: at.clone() }), location: at.clone() });
    }
    let cond: E = alloc(Expression::Binary { left, op: BinaryOp::Lt, right: ident(LEN), location: at.clone() });
    let wl: S = alloc(Statement::While { condition: cond, body: stmts, label: label.map(str::to_string), location: at });
    Box::leak(vec![len, idx, wl].into_boxed_slice())
}

fn rewrite_stmt(s: S, p: &str, row: E) -> S {
    match s {
        Statement::Assignment { target, value, compound_op, location } => alloc(Statement::Assignment {
            target: rewrite(target, p, row),
            value: rewrite(value, p, row),
            compound_op: *compound_op,
            location: location.clone(),
        }),
        // reached only under the test-only mutants (`formutshadow` rewrites past a `let`; the others leave it)
        Statement::Let { pattern, mutable, type_, value, else_block: None, location } => alloc(Statement::Let {
            pattern: pattern.clone(),
            mutable: *mutable,
            type_: type_.clone(),
            value: rewrite(value, p, row),
            else_block: None,
            location: location.clone(),
        }),
        other => other,
    }
}

/// `e` with every field path rooted at `p` re-rooted at `row` (`v[#i]`).
fn rewrite(e: E, p: &str, row: E) -> E {
    match e {
        Expression::FieldAccess { object: Expression::Identifier { name, .. }, field, location } if name == p => {
            alloc(Expression::FieldAccess { object: row, field: field.clone(), location: location.clone() })
        }
        Expression::FieldAccess { object, field, location } => {
            let o = rewrite(object, p, row);
            if std::ptr::eq(o, *object) {
                return e;
            }
            alloc(Expression::FieldAccess { object: o, field: field.clone(), location: location.clone() })
        }
        Expression::Binary { left, op, right, location } => {
            alloc(Expression::Binary { left: rewrite(left, p, row), op: *op, right: rewrite(right, p, row), location: location.clone() })
        }
        Expression::Unary { op, operand, location } => alloc(Expression::Unary { op: *op, operand: rewrite(operand, p, row), location: location.clone() }),
        Expression::Index { object, index, location } => {
            alloc(Expression::Index { object: rewrite(object, p, row), index: rewrite(index, p, row), location: location.clone() })
        }
        _ => e,
    }
}
