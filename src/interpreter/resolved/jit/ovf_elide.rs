//! The overflow check of a `while` loop's counter increment, removed where it cannot fire (counter `ovfelide`).
//!
//! An integer `+` checks for overflow and leaves machine code when it fires (`lower_expr.rs::int_arith`, `range`).
//! In `while j < e { ...; j += 1 }` the increment's check cannot fire, so it is emitted as a bare add. Removing it
//! removes an exit, and with it the reason to keep the variables in scope live up to the increment.
//!
//! Proof. Let `t` be `j`'s integer width. The increment `j += 1` (or `j = j + 1`) is a top-level statement of the
//! body, so in any iteration it runs at most once, and only after the condition was evaluated true at the head of
//! that iteration (a `continue` goes back to the head, a `break` leaves). The condition is `j < e` or an `&&` chain
//! with that conjunct, so at the check `j < e` held; `e` is a local of the same width `t` (or an unsuffixed integer
//! literal whose value is at most `t::MAX`), so `e <= t::MAX` and `j <= t::MAX - 1`. Nothing defines `j` between the
//! check and the increment, because nothing in the loop defines `j` but the increment:
//! - no other assignment names `j` as its target, at any depth (nested blocks, nested loops);
//! - no pattern of the body binds the name `j` (a `let`, a `for` pattern), so the increment's `j` is the
//!   condition's (same binding, same width at the head and at the increment: a width that changes refuses the loop);
//! - `j` is never handed out where it could be written: not a call, method or macro argument by itself or as `&j` /
//!   `&mut j` (Windjammer infers `&mut` for a parameter the callee writes, and the walker passes the place), not a
//!   method receiver, and there is no closure, block or task expression in the loop;
//! - `j` is not a walker slot (`SlotKind::Boxed`): a local a closure captures, or one any `&mut j` names (an island,
//!   so the slot is boxed for the whole function), could be written by code the loop runs through a closure-run
//!   statement, whose reload defines the variable;
//! - `j` is a plain local of the loop's machine code (`Bind::Var`): not a field, a global or a handle.
//!
//! So `t::MIN < j + 1 <= t::MAX`: the result is in `t`'s range, exactly what the checked add computes, without the
//! exit. `e` may change
//! anywhere in the loop: only its value at the check matters. Not covered (the check is kept): `<=`, a step other
//! than `1`, a counter of another width than the bound (an `i64` literal counter against a `usize` bound may be at
//! `i64::MAX` while the bound is larger), `||`.
//!
//! Test-only mutants (debug builds), one per dropped condition: `ovfle` (`<=`), `ovfstep` (any positive step),
//! `ovfor` (a `||` operand), `ovftop` (an increment in a nested block), `ovfdefs` (other definitions), `ovfalias`
//! (`j` handed out), `ovfboxed` (a walker slot), `ovfwidth` (the widths). `ovfalias` drops a second guard: the walker
//! boxes every local it hands to a writing callee as a place, so no program reaches it while `ovfboxed` holds.
//! `nofast-ovfelide` keeps every check.

use super::kinds::{mutant, Ty};
use super::lower::{Bind, Lo, Val, E, S};
use crate::interpreter::engine::Interpreter;
use crate::interpreter::int::IntTy;
use crate::interpreter::resolved::osr::SlotKind;
use crate::parser::{BinaryOp, CompoundOp, Expression, Literal, Pattern, Statement, UnaryOp};
use cranelift_codegen::ir::InstBuilder;

/// The loop's bound: a local, or an unsuffixed integer literal.
#[derive(Clone, Copy)]
enum Bound {
    Var(&'static str),
    Lit(i64),
}

/// An increment the syntax allows to elide: the statement, the counter's name, the bound.
struct Cand {
    inc: S,
    name: &'static str,
    bound: Bound,
}

/// Widths whose `+ 1` the proof covers (every width machine code holds as one `i64`).
const WIDTHS: [IntTy; 11] =
    [IntTy::I8, IntTy::I16, IntTy::I32, IntTy::I64, IntTy::Isize, IntTy::U8, IntTy::U16, IntTy::U32, IntTy::U64, IntTy::Usize, IntTy::Lit];

impl Lo<'_, '_> {
    /// At a `while` loop's head: note the increment of `body` whose check cannot fire (`ovf_leave` with the result
    /// forgets it after the body).
    pub(super) fn ovf_enter(&mut self, cond: E, body: &'static [S]) -> usize {
        let mark = self.ovf.len();
        if self.it.fast_off("ovfelide") {
            return mark;
        }
        let Some(c) = candidate(self.it, cond, body) else { return mark };
        let Some(Bind::Var(id)) = self.lookup(c.name).cloned() else { return mark };
        let Ty::Int(t) = self.vars[id].ty else { return mark };
        if !WIDTHS.contains(&t) || !self.unshared(id) {
            return mark;
        }
        let any = mutant(self.it, "ovfwidth");
        let ok = match c.bound {
            Bound::Var(e) => matches!(self.lookup(e), Some(Bind::Var(b)) if any || self.vars[*b].ty == Ty::Int(t)),
            Bound::Lit(k) => any || (k as i128) <= t.max(),
        };
        if ok {
            self.ovf.push((c.inc as *const _ as usize, id));
        }
        mark
    }

    pub(super) fn ovf_leave(&mut self, mark: usize) {
        self.ovf.truncate(mark);
    }

    /// Statement `s` is a noted increment: `j + 1` without the overflow check (`None`: lower it as usual).
    pub(super) fn ovf_increment(&mut self, s: S) -> Option<Option<()>> {
        let key = s as *const _ as usize;
        let &(_, id) = self.ovf.iter().rev().find(|(k, _)| *k == key)?;
        let Statement::Assignment { target: Expression::Identifier { name, .. }, .. } = s else { return None };
        if !matches!(self.lookup(name), Some(Bind::Var(v)) if *v == id) {
            return None;
        }
        let ty = self.vars[id].ty;
        let step = inc_step(s, name, true)?;
        let cur = self.b.use_var(self.vars[id].var);
        let r = self.b.ins().iadd_imm(cur, step);
        self.ovfelide = true;
        Some(self.set_var(id, Val::of(r, ty)))
    }

    /// Variable `id` is a local of a known slot that is not a walker slot (test-only mutant `ovfboxed`: any slot).
    fn unshared(&self, id: usize) -> bool {
        let slot = self.vars[id].slot;
        if mutant(self.it, "ovfboxed") {
            return true;
        }
        // an inlined callee's slots are offset (`Lo::new_var`); a caller variable bound to a callee parameter is not
        let raw = match (self.inl.is_some(), slot.checked_sub(super::inline_step::SLOTS)) {
            _ if slot == super::lower::NO_SLOT => return false,
            (true, Some(r)) => r,
            (true, None) => return false,
            (false, _) => slot,
        };
        matches!(self.reg().kind(raw), Some(SlotKind::Plain | SlotKind::Typed(_)))
    }
}

/// The first `j < e` conjunct of `cond` whose increment the body's syntax allows to elide.
fn candidate(it: &Interpreter, cond: E, body: &'static [S]) -> Option<Cand> {
    let m = |n: &str| mutant(it, n);
    let mut cs = Vec::new();
    conjuncts(cond, m("ovfor"), &mut cs);
    for c in cs {
        let Expression::Binary { left: Expression::Identifier { name, .. }, op, right, .. } = c else { continue };
        if !(*op == BinaryOp::Lt || (*op == BinaryOp::Le && m("ovfle"))) {
            continue;
        }
        let bound = match right {
            Expression::Identifier { name: e, .. } if e != name => Bound::Var(e.as_str()),
            Expression::Literal { value: Literal::Int(k), .. } => Bound::Lit(*k),
            _ => continue,
        };
        let name = name.as_str();
        let Some(inc) = find_inc(body, name, m("ovfstep"), m("ovftop")) else { continue };
        let scan = Scan { name, inc, defs: !m("ovfdefs"), alias: !m("ovfalias") };
        if scan.expr(cond) && scan.block(body) {
            return Some(Cand { inc, name, bound });
        }
    }
    None
}

/// The operands of an `&&` chain (test-only mutant `ovfor`: of `||` too).
fn conjuncts(e: E, or: bool, out: &mut Vec<E>) {
    match e {
        Expression::Binary { left, op: BinaryOp::And, right, .. } => {
            conjuncts(left, or, out);
            conjuncts(right, or, out);
        }
        Expression::Binary { left, op: BinaryOp::Or, right, .. } if or => {
            conjuncts(left, or, out);
            conjuncts(right, or, out);
        }
        _ => out.push(e),
    }
}

/// The first top-level statement of `body` that is `j += 1` or `j = j + 1` (mutants: `any_step`, any positive
/// literal; `nested`, at any depth).
fn find_inc(body: &'static [S], j: &str, any_step: bool, nested: bool) -> Option<S> {
    for s in body {
        if inc_step(s, j, any_step).is_some() {
            return Some(s);
        }
        if nested {
            let inner = match s {
                Statement::If { then_block, else_block, .. } => {
                    find_inc(then_block, j, any_step, true).or_else(|| else_block.as_deref().and_then(|b| find_inc(b, j, any_step, true)))
                }
                Statement::While { body, .. } | Statement::For { body, .. } => find_inc(body, j, any_step, true),
                _ => None,
            };
            if inner.is_some() {
                return inner;
            }
        }
    }
    None
}

/// The step of `s` when it is `j += k` or `j = j + k` with `k` an unsuffixed literal: 1, or any positive one.
fn inc_step(s: S, j: &str, any_step: bool) -> Option<i64> {
    let Statement::Assignment { target: Expression::Identifier { name, .. }, value, compound_op, .. } = s else { return None };
    if name != j {
        return None;
    }
    let k = match (compound_op, value) {
        (Some(CompoundOp::Add), Expression::Literal { value: Literal::Int(k), .. }) => *k,
        (
            None,
            Expression::Binary {
                left: Expression::Identifier { name: l, .. },
                op: BinaryOp::Add,
                right: Expression::Literal { value: Literal::Int(k), .. },
                ..
            },
        ) if l == j => *k,
        _ => return None,
    };
    (k == 1 || (any_step && k > 0)).then_some(k)
}

/// The syntax check of a loop body for counter `name` (each flag off is a test-only mutant).
struct Scan {
    name: &'static str,
    inc: S,
    defs: bool,
    alias: bool,
}

impl Scan {
    fn block(&self, list: &[S]) -> bool {
        list.iter().all(|s| self.stmt(s))
    }

    /// A pattern that binds nothing but plain names, none of them the counter.
    fn pattern(&self, p: &Pattern) -> bool {
        match p {
            Pattern::Identifier(n) | Pattern::MutBinding(n) => n != self.name,
            Pattern::Wildcard => true,
            _ => false,
        }
    }

    fn stmt(&self, s: S) -> bool {
        if std::ptr::eq(s, self.inc) {
            return true;
        }
        match s {
            Statement::Let { pattern, value, else_block: None, .. } => self.pattern(pattern) && self.expr(value),
            Statement::Assignment { target, value, .. } => {
                let names_j = matches!(target, Expression::Identifier { name, .. } if name == self.name);
                !(names_j && self.defs) && self.expr(target) && self.expr(value)
            }
            Statement::Expression { expr, .. } => self.expr(expr),
            Statement::If { condition, then_block, else_block, .. } => {
                self.expr(condition) && self.block(then_block) && else_block.as_deref().is_none_or(|b| self.block(b))
            }
            Statement::While { condition, body, .. } => self.expr(condition) && self.block(body),
            Statement::For { pattern, iterable, body, .. } => self.pattern(pattern) && self.expr(iterable) && self.block(body),
            Statement::Break { value, .. } | Statement::Return { value, .. } => value.is_none_or(|v| self.expr(v)),
            Statement::Continue { .. } => true,
            _ => false,
        }
    }

    /// `e` is the counter itself or a reference to it: handing it to a call could write it.
    fn handed(&self, e: E) -> bool {
        let base = match e {
            Expression::Unary { op: UnaryOp::Ref | UnaryOp::MutRef, operand, .. } => operand,
            _ => e,
        };
        self.alias && matches!(base, Expression::Identifier { name, .. } if name == self.name)
    }

    fn args(&self, args: &[(Option<String>, E)]) -> bool {
        args.iter().all(|(_, a)| !self.handed(a) && self.expr(a))
    }

    fn expr(&self, e: E) -> bool {
        match e {
            Expression::Literal { .. } | Expression::Identifier { .. } => true,
            Expression::Binary { left, right, .. } => self.expr(left) && self.expr(right),
            Expression::Unary { operand, .. } => !self.handed(e) && self.expr(operand),
            Expression::Call { function, arguments, .. } => self.expr(function) && self.args(arguments),
            Expression::MethodCall { object, arguments, .. } => !self.handed(object) && self.expr(object) && self.args(arguments),
            Expression::MacroInvocation { args, .. } => args.iter().all(|a| !self.handed(a) && self.expr(a)),
            Expression::FieldAccess { object, .. } => self.expr(object),
            Expression::StructLiteral { fields, .. } => fields.iter().all(|(_, f)| self.expr(f)),
            Expression::MapLiteral { pairs, .. } => pairs.iter().all(|(k, v)| self.expr(k) && self.expr(v)),
            Expression::Range { start, end, .. } => self.expr(start) && self.expr(end),
            Expression::Cast { expr, .. } | Expression::TryOp { expr, .. } => self.expr(expr),
            Expression::Index { object, index, .. } => self.expr(object) && self.expr(index),
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements.iter().all(|x| self.expr(x)),
            _ => false,
        }
    }
}
