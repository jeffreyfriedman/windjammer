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
//! exit. `e` may change anywhere in the loop: only its value at the check matters.
//!
//! The same holds for the expression `j + 1` anywhere in the body before the increment (counter `nextelide`, as in
//! `let k = j + 1` of a triangular loop): it runs after the condition held in the same iteration and before the only
//! statement that defines `j`, so `j` still has the value compared below `e`. It is elided only while lowering is
//! between the condition and the increment (`ovf_next_arm`, `ovf_next_stmt`): not in the condition itself, where `j`
//! may already equal `e` after the last increment, and not after the increment, which is top-level, so everything
//! lowered after it runs after it in the same iteration. `j` is the counter's variable, not its name.
//!
//! Length bounds. A `Vec`'s length is at most `isize::MAX`: its elements are `Value`s or, packed, `bool`s, `i64`s or
//! `f64`s (`interpreter/vecbody.rs:16-27`, `interpreter/value.rs:248`), none zero-sized, and a Rust `Vec` of a
//! non-zero-sized type holds at most `isize::MAX` bytes; `VecBody::len` is that `Vec`'s length
//! (`interpreter/vecbody.rs:136-141`). So when `e` is a length, `e <= isize::MAX = i64::MAX`, and a 64-bit counter
//! (`i64`, `isize`, `usize`, or an unsuffixed integer, which the walker keeps as an `i64`) cannot overflow at
//! `j < e`, whatever their widths. `e` is a length when it is
//! - `v.len()` written in the condition itself, `v` a `Vec` handle of the loop: machine code computes it at each check
//!   with the runtime `len` of a `Vec`, which leaves machine code on any other value (`lower_expr.rs::method`,
//!   `rt.rs::len`), or
//! - a local bound by an immutable `let e = v.len()` that machine code lowered the same way (`ovf_len_let`): that `let`
//!   is its only definition (the front end refuses an assignment to a local not declared `mut`, WJ0051).
//!
//! The method is decided by how it was lowered, never by its name: a struct's own `len` (inlined as a method of a
//! struct value) is no bound, nor a length the walker computed (it dispatches `len` by the receiver's run-time value,
//! and a parameter's declared type does not constrain the value passed), a map's or a string's (machine code does not
//! lower them), or a parameter, a field or arithmetic. A counter narrower than 64 bits keeps its check.
//!
//! Not covered (the check is kept): `<=`, a step other than `1`, a counter of another width than its bound other than
//! the length case (an `i64` literal counter against a `usize` local may be at `i64::MAX` while the bound is larger),
//! `||`.
//!
//! Test-only mutants (debug builds), one per dropped condition: `ovfle` (`<=`), `ovfstep` (any positive step),
//! `ovfor` (a `||` operand), `ovftop` (an increment in a nested block), `ovfdefs` (other definitions), `ovfalias`
//! (`j` handed out), `ovfboxed` (a walker slot), `ovfwidth` (the widths). `ovfalias` drops a second guard: the walker
//! boxes every local it hands to a writing callee as a place, so no program reaches it while `ovfboxed` holds.
//! Length bounds: `ovflenvec` (`x.len()` in the condition, whatever `x`), `ovflenmut` (a `let mut`), `ovflenname` (a
//! `let` of a method named `len`, however lowered), `ovflenany` (any immutable `let`), `ovflen64` (any counter width).
//! Two cannot be killed: `ovflen64` needs a `Vec` of more than `i32::MAX` elements to overflow, and `ovflenname` needs
//! a `let e = x.len()` machine code lowers other than as a `Vec`'s, and there is none (`ovf_len_let`).
//! `j + 1`: `ovfnxttop` (still elided after the increment), `ovfnxtcond` (elided in the condition).
//! `nofast-nextelide` keeps every check of `j + 1`.
//! `nofast-ovfelide` keeps every check.

use super::kinds::{mutant, Class, Ty};
use super::lower::{Bind, Lo, Val, E, S};
use crate::interpreter::engine::Interpreter;
use crate::interpreter::int::IntTy;
use crate::interpreter::resolved::osr::SlotKind;
use crate::parser::{BinaryOp, CompoundOp, Expression, Literal, Pattern, Statement, UnaryOp};
use cranelift_codegen::ir::InstBuilder;

/// The loop's bound: a local, an unsuffixed integer literal, or `v.len()` of a local `v`.
#[derive(Clone, Copy)]
enum Bound {
    Var(&'static str),
    Lit(i64),
    Len(&'static str),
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
        if !WIDTHS.contains(&t) || !self.unshared(id, "ovfboxed") {
            return mark;
        }
        let any = mutant(self.it, "ovfwidth");
        // a length bound is at most `isize::MAX`: it covers the 64-bit counters (`ovflen64`: any width)
        let wide = mutant(self.it, "ovflen64") || matches!(t, IntTy::Lit | IntTy::I64 | IntTy::Isize | IntTy::Usize);
        let ok = match c.bound {
            Bound::Var(e) => matches!(self.lookup(e), Some(Bind::Var(b)) if any || self.vars[*b].ty == Ty::Int(t) || (wide && self.ovf_len.contains(b))),
            Bound::Lit(k) => any || (k as i128) <= t.max(),
            // lowered by `lower_expr.rs::method` only for a `Vec` handle: the runtime `len`, which leaves on anything else
            Bound::Len(v) => wide && (mutant(self.it, "ovflenvec") || matches!(self.lookup(v), Some(Bind::Handle(_, Class::Vec(_))))),
        };
        if ok {
            self.ovf.push((c.inc as *const _ as usize, id));
            // `ovfnxtcond`: active in the condition too
            if !self.it.fast_off("nextelide") {
                self.nxt.push((mark, mutant(self.it, "ovfnxtcond")));
            }
        }
        mark
    }

    /// The condition of the loop `ovf_enter` returned `mark` for is lowered: its counter's `j + 1` needs no check from
    /// here up to the increment (`ovf_next`).
    pub(super) fn ovf_next_arm(&mut self, mark: usize) {
        for e in self.nxt.iter_mut().filter(|e| e.0 >= mark) {
            e.1 = true;
        }
    }

    /// Statement `s` is about to be lowered: when it is a noted increment, its counter's `j + 1` keeps its check from
    /// here on (test-only mutant `ovfnxttop`: it does not).
    pub(super) fn ovf_next_stmt(&mut self, s: S) {
        if self.nxt.is_empty() || mutant(self.it, "ovfnxttop") {
            return;
        }
        let key = s as *const _ as usize;
        for e in &mut self.nxt {
            if self.ovf[e.0].0 == key {
                e.1 = false;
            }
        }
    }

    /// `left op right` is `j + 1`, `j` the counter of an active entry of `nxt`: the sum without the overflow check
    /// (`None`: lower it as usual). Proof (E3): the entry is active only between the loop's condition and its
    /// increment, in the same iteration; there `j < e` held at the head and nothing defined `j` since (the conditions
    /// of the increment's own elision, above), so `j + 1 <= e <= t::MAX` and `j + 1 > t::MIN`.
    pub(super) fn ovf_next(&mut self, op: BinaryOp, left: E, right: E) -> Option<Val> {
        if self.nxt.is_empty() || op != BinaryOp::Add || !matches!(right, Expression::Literal { value: Literal::Int(1), .. }) {
            return None;
        }
        let Expression::Identifier { name, .. } = left else { return None };
        let Some(Bind::Var(id)) = self.lookup(name).cloned() else { return None };
        if !self.nxt.iter().any(|&(k, active)| active && self.ovf[k].1 == id) {
            return None;
        }
        let ty = self.vars[id].ty;
        let cur = self.b.use_var(self.vars[id].var);
        let r = self.b.ins().iadd_imm(cur, 1);
        self.nextelide = true;
        Some(Val::of(r, ty))
    }

    /// After `let n = value` bound variable `id`: note `n` as a length bound when the `let` is immutable and its value
    /// is exactly the runtime `len` of a `Vec` (`len_call`: the receiver `lower_expr.rs::method` lowered it for; a
    /// struct's own `len`, a map's or a string's never is one). `ovflenname` cannot be killed: machine code lowers no
    /// other `let e = x.len()` (an untyped `let` of a struct receiver binds a struct value, which a scalar result
    /// refuses; a typed `let` of any call is refused: `lower.rs`, `Statement::Let`). Test-only mutants: `ovflenmut` (a `let mut` too), `ovflenname` (any method
    /// named `len`, however it was lowered), `ovflenany` (any value).
    pub(super) fn ovf_len_let(&mut self, id: usize, s: S, len_call: Option<E>) {
        let Statement::Let { pattern, mutable, value, .. } = s else { return };
        let fixed = (!*mutable && matches!(pattern, Pattern::Identifier(_))) || mutant(self.it, "ovflenmut");
        let is_len = match value {
            Expression::MethodCall { object, method, arguments, type_args: None, .. } if method == "len" && arguments.is_empty() => {
                len_call.is_some_and(|o| std::ptr::eq(o, *object)) || mutant(self.it, "ovflenname")
            }
            _ => false,
        };
        let len = is_len || mutant(self.it, "ovflenany");
        if fixed && len && self.vars[id].ty == Ty::Int(IntTy::Usize) {
            self.ovf_len.push(id);
        }
    }

    pub(super) fn ovf_leave(&mut self, mark: usize) {
        self.ovf.truncate(mark);
        self.nxt.retain(|e| e.0 < mark);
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

    /// Variable `id` is a local of a known slot that is not a walker slot (test-only mutant `any`: any slot).
    pub(super) fn unshared(&self, id: usize, any: &str) -> bool {
        let slot = self.vars[id].slot;
        if mutant(self.it, any) {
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
            Expression::MethodCall { object: Expression::Identifier { name: v, .. }, method, arguments, type_args: None, .. }
                if method == "len" && arguments.is_empty() && v != name =>
            {
                Bound::Len(v.as_str())
            }
            _ => continue,
        };
        let name = name.as_str();
        let Some(inc) = find_inc(body, name, m("ovfstep"), m("ovftop")) else { continue };
        let scan = Scan { name, inc: Some(inc), defs: !m("ovfdefs"), alias: !m("ovfalias") };
        if scan.expr(cond) && scan.block(body) {
            return Some(Cand { inc, name, bound });
        }
    }
    None
}

/// The operands of an `&&` chain (test-only mutant `ovfor`: of `||` too).
pub(super) fn conjuncts(e: E, or: bool, out: &mut Vec<E>) {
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
pub(super) fn find_inc(body: &'static [S], j: &str, any_step: bool, nested: bool) -> Option<S> {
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
pub(super) fn inc_step(s: S, j: &str, any_step: bool) -> Option<i64> {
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

/// The syntax check of a loop body for counter `name`, whose one definition may be `inc` (each flag off is a test-only
/// mutant).
pub(super) struct Scan {
    pub(super) name: &'static str,
    pub(super) inc: Option<S>,
    pub(super) defs: bool,
    pub(super) alias: bool,
}

impl Scan {
    pub(super) fn block(&self, list: &[S]) -> bool {
        list.iter().all(|s| self.stmt(s))
    }

    /// A pattern that binds nothing but plain names, none of them the counter.
    pub(super) fn pattern(&self, p: &Pattern) -> bool {
        match p {
            Pattern::Identifier(n) | Pattern::MutBinding(n) => n != self.name,
            Pattern::Wildcard => true,
            _ => false,
        }
    }

    fn stmt(&self, s: S) -> bool {
        if self.inc.is_some_and(|i| std::ptr::eq(s, i)) {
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

    pub(super) fn expr(&self, e: E) -> bool {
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
