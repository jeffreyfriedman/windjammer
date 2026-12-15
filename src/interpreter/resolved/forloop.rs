//! `for` loops of `--engine=resolved`: integer ranges count in place (typed bounds make the variable a
//! typed slot), anything else iterates the walker's way (`iter::as_iter`). A range loop is an OSR
//! site: once hot, its remaining iterations can run as machine code (`jit/osr.rs`), which hands back
//! the counter to go on from.
//!
//! A loop over a collection has the walker's three forms (`eval_stmt.rs::exec_for`;
//! docs/design/interp-soundness/for-in-struct.md), chosen as the walker chooses them:
//!
//! - write-back: the iterable is a place and the body changes the loop variable. The length is read once; each turn
//!   reads its element from the place, binds the variable to it, runs the body and stores the variable back, unless
//!   the body failed (`write_back`);
//! - by reference: the iterable's raw value is a reference (`&mut v`, a local holding a parameter's reference). The
//!   items are references to the elements (`Interpreter::for_source`), so the variable is a boxed local;
//! - by value: the collection as it was when the loop started.

use super::compile::{block, block_open, scope_clear, scoped, slot_kind, store, Cx, Kind, E};
use super::expr::{self, X};
use super::island;
use super::osr::{self, BlockInfo, OsrSite};
use super::typed::{self, I};
use super::Code;
use crate::interpreter::engine::Interpreter;
use crate::interpreter::error::{Ctl, R};
use crate::interpreter::eval_stmt::loop_exit;
use crate::interpreter::int::IntTy;
use crate::interpreter::value::{Place, Proj, Value};
use crate::parser::{Expression, Pattern, Statement, UnaryOp};
use std::rc::Rc;

type S = &'static Statement<'static>;

/// The loop variable's slot (in a new scope the caller pops), or `Err(())` for an unsupported pattern. `boxed`: the
/// variable may be bound to a reference (by-reference iteration), so it is a walker slot.
fn loop_var(cx: &mut Cx, pattern: &'static Pattern<'static>, ty: Option<IntTy>, boxed: bool) -> Result<Option<usize>, ()> {
    cx.enter();
    match pattern {
        Pattern::Identifier(n) | Pattern::MutBinding(n) if boxed => Ok(Some(cx.declare_boxed(n.as_str()))),
        Pattern::Identifier(n) | Pattern::MutBinding(n) => Ok(Some(cx.declare(n.as_str(), ty))),
        Pattern::Wildcard => Ok(None),
        _ => {
            cx.leave();
            Err(())
        }
    }
}

/// The loop variable and the body, registered for machine-code loops: `(slot, kind, body, scope)`. The body is not
/// scoped: `scope` is what releasing an iteration's locals takes (`osr::close_block`, as the walker's scope is
/// popped per iteration).
fn var_and_open_body(cx: &mut Cx, s: S, pattern: &'static Pattern<'static>, body: &'static [S], boxed: bool) -> Option<(Option<usize>, Kind, Code, BlockInfo, Vec<(&'static str, usize)>)> {
    let slot = loop_var(cx, pattern, None, boxed).ok()?;
    let kind = slot_kind(cx, slot);
    let body_scope = cx.in_loop(|cx| block_open(cx, body));
    cx.reg.record_for(s, slot, BlockInfo { poison: cx.boxed_here(), clear: scope_clear(cx) });
    let mut scope = BlockInfo { poison: cx.boxed_here(), clear: scope_clear(cx) };
    // the locals the walker's scope holds when the turn's store fails: those visible at the loop, the variable, then
    // the body's own (the walker's body shares the variable's scope: all are released after the store)
    let mut names = cx.all_locals();
    cx.leave();
    let (code, inner, info) = body_scope?;
    scope.poison.extend(info.poison);
    scope.clear.extend(info.clear);
    names.extend(inner);
    Some((slot, kind, code, scope, names))
}

/// The loop variable and the body (released per iteration as the walker's scope is), registered
/// for machine-code loops: `(slot, kind, body)`.
fn var_and_body(cx: &mut Cx, s: S, pattern: &'static Pattern<'static>, ty: Option<IntTy>, body: &'static [S]) -> Option<(Option<usize>, Kind, Code)> {
    let slot = loop_var(cx, pattern, ty, false).ok()?;
    let kind = slot_kind(cx, slot);
    let code = cx.in_loop(|cx| block(cx, body));
    cx.reg.record_for(s, slot, BlockInfo { poison: cx.boxed_here(), clear: scope_clear(cx) });
    let code = scoped(cx, code);
    cx.leave();
    Some((slot, kind, code?))
}

/// Test-only mutants (debug builds, `WJ_JIT_MUTANT=<name>`): one rule of the loop forms is broken so the differential
/// tests can show they would catch it. Always off in release.
fn mutant(it: &Interpreter, name: &str) -> bool {
    cfg!(debug_assertions) && it.jit_mutant.as_deref() == Some(name)
}

pub(super) fn for_stmt(cx: &mut Cx, s: S, pattern: &'static Pattern<'static>, iterable: E, body: &'static [S], label: Option<&'static str>) -> Option<Code> {
    // ADR-0049: `for p in mut v` writes through to each element of `v`
    let target = Interpreter::writing_loop_place(iterable);
    if target.is_some() && cx.it.fast_off("forwb") {
        return None;
    }
    // a body that uses the variable only through field paths may run as an index loop (`formut.rs`; off by default)
    if let Some(t) = target {
        if let Some(c) = super::formut::lower(cx, s, pattern, t, body, label) {
            return Some(c);
        }
    }
    let place = match target {
        Some(t) => Some(super::place::resolver(cx, t)?),
        None => None,
    };
    // a boxed local may hold a reference, which the walker iterates by reference (a `&mut` parameter)
    let boxed = match iterable {
        Expression::Identifier { name, .. } if cx.boxed_ident(iterable) => Some((name.as_str(), cx.local(name)?)),
        _ => None,
    };
    let site = Rc::new(OsrSite::new(s, cx.all_locals(), Rc::downgrade(&cx.reg)));
    // `raw`: the value may be a reference
    let (src, raw): (Code, bool) = match (iterable, boxed) {
        (_, Some((name, slot))) => (Box::new(move |it, b| island::read_boxed_raw(it, b + slot, name)), true),
        (Expression::Range { start, end, inclusive, .. }, _) => match (expr::expr(cx, start)?, expr::expr(cx, end)?) {
            // `for i in a..b` over typed bounds: count in place, the variable is a typed slot
            (X::I(s0, st), X::I(e0, et)) => return typed_for(cx, s, (s0, e0, *inclusive, IntTy::unify(st, et)), pattern, body, label, site),
            (s0, e0) => (expr::range_code(s0.clean().code(), e0.clean().code(), *inclusive), false),
        },
        // `for x in &mut v`: a reference to the place, as the walker evaluates `&mut`
        (Expression::Unary { op: UnaryOp::MutRef, operand, .. }, _) => {
            let place = super::place::resolver(cx, operand)?;
            let value = expr::expr_eval(cx, operand)?.code();
            let src: Code = Box::new(move |it, b| match place(it, b)? {
                Some(p) => Ok(Value::Ref(Box::new(p))),
                None => value(it, b),
            });
            (src, true)
        }
        _ => match expr::expr(cx, iterable)? {
            X::R(c) => (c, true),
            x => (x.code(), false),
        },
    };
    if place.is_none() && !raw {
        return plain_for(cx, s, src, pattern, body, label, site);
    }
    if raw && cx.it.fast_off("forref") {
        return None;
    }
    let (slot, kind, open, scope, names) = var_and_open_body(cx, s, pattern, body, raw)?;
    // the body's locals start after the visible ones and the variable
    let body_from = site.names.len() + usize::from(slot.is_some());
    Some(Box::new(move |it, b| {
        if let Some(place) = &place {
            if let Some(place) = place(it, b)? {
                if let Value::Vec(items) = place.read()? {
                    let n = items.len();
                    drop(items);
                    it.fast.forwb += 1;
                    return write_back(it, b, (&place, n), (slot, kind), (&open, &scope, &names, body_from), label);
                }
            }
        }
        let mut v = src(it, b)?;
        if raw {
            it.fast.forref += 1;
            // test-only mutants (debug builds). `forrefsnap`: a reference is iterated as the collection it reaches
            // was; `forsnapref`: a collection the local holds is iterated by reference to the local
            if mutant(it, "forrefsnap") {
                v = crate::interpreter::place::strip_refs(v)?;
            } else if mutant(it, "forsnapref") && !matches!(v, Value::Ref(_)) {
                if let Some(Value::Ref(p)) = boxed.map(|(_, s)| &it.rstack[b + s]) {
                    v = Value::Ref(Box::new(Place::of_slot(p.slot.clone())));
                }
            }
            v = it.for_source(v)?;
        }
        // the body with its iteration's locals released, as `scoped` makes it
        let body = |it: &mut Interpreter| {
            let r = open(it, b);
            osr::close_block(it, b, Some(&scope), r)
        };
        if let Value::Range(r, ty) = v {
            let mut i = r.0;
            while i < r.1 {
                it.poll_stop()?;
                if let Some(s) = slot {
                    store(it, b + s, Value::Int(i, ty), kind);
                }
                if loop_exit(body(it), label)?.is_some() {
                    break;
                }
                i += 1;
            }
            return Ok(Value::Unit);
        }
        let iter = crate::interpreter::iter::as_iter(it, v)?;
        while let Some(x) = crate::interpreter::iter::next(it, &iter)? {
            it.poll_stop()?;
            if let Some(s) = slot {
                store(it, b + s, x, kind);
            }
            if loop_exit(body(it), label)?.is_some() {
                break;
            }
        }
        Ok(Value::Unit)
    }))
}

/// A loop over a value that is no reference, by value: a range, or the collection as it was when the loop started.
fn plain_for(cx: &mut Cx, s: S, src: Code, pattern: &'static Pattern<'static>, body: &'static [S], label: Option<&'static str>, site: Rc<OsrSite>) -> Option<Code> {
    let (slot, kind, body) = var_and_body(cx, s, pattern, None, body)?;
    Some(Box::new(move |it, b| {
        let v = src(it, b)?;
        if let Value::Range(r, ty) = v {
            return range(it, b, (r.0, r.1, ty), (slot, kind), &body, label, &site);
        }
        let iter = crate::interpreter::iter::as_iter(it, v)?;
        while let Some(x) = crate::interpreter::iter::next(it, &iter)? {
            it.poll_stop()?;
            if let Some(s) = slot {
                store(it, b + s, x, kind);
            }
            if loop_exit(body(it, b), label)?.is_some() {
                break;
            }
        }
        Ok(Value::Unit)
    }))
}

/// What the write-back loop runs per turn: the unscoped body, its scope, and the locals a failed store names.
/// (names listed from `.3` on are the body's own).
type Turn<'a> = (&'a Code, &'a BlockInfo, &'a [(&'static str, usize)], usize);

/// The write-back form over the `n` elements `place` had when the loop started: the walker's loop
/// (`eval_stmt.rs::exec_for`, `run_iteration_wb`), statement for statement.
fn write_back(it: &mut Interpreter, b: usize, (place, n): (&Place, usize), (slot, kind): (Option<usize>, Kind), (body, scope, names, body_from): Turn, label: Option<&'static str>) -> R {
    // test-only mutant (debug builds). `wbskip`: the variable is not stored back. When an element is read and how often
    // the length is read cannot be observed: the body of a writing loop cannot name its collection (WJ0202, ADR-0049)
    let skip = mutant(it, "wbskip");
    let mut i = 0;
    while i < n {
        it.poll_stop()?;
        let elem = place.proj(Proj::Index(i));
        let item = elem.read()?;
        if let Some(s) = slot {
            store(it, b + s, item, kind);
        }
        let r = body(it, b);
        // the variable's turn ends: unless the body failed, its value becomes the element, which must still be there
        // (when it is gone the loop fails with the variable still bound, as in the walker)
        if !matches!(&r, Err(Ctl::Err(_))) && !skip {
            let stored = elem.read().and_then(|old| {
                let new = match slot {
                    Some(s) => match (&it.rstack[b + s], kind) {
                        (Value::Ref(p), Kind::Boxed) => p.slot.borrow().clone(),
                        (v, _) => v.clone(),
                    },
                    None => old,
                };
                elem.write(new)
            });
            if let Err(mut e) = stored {
                if let Ctl::Err(e) = &mut e {
                    // a body local that has not run yet holds the cleared `()` (the walker has not defined it)
                    let live: Vec<(&'static str, usize)> = names.iter().enumerate().filter(|(k, (_, s))| *k < body_from || !matches!(it.rstack[b + s], Value::Unit)).map(|(_, x)| *x).collect();
                    it.attach_slot_locals(e, &live, b);
                }
                return Err(e);
            }
        }
        if loop_exit(osr::close_block(it, b, Some(scope), r), label)?.is_some() {
            break;
        }
        i += 1;
    }
    Ok(Value::Unit)
}

fn typed_for(cx: &mut Cx, s: S, bounds: (I, I, bool, IntTy), pattern: &'static Pattern<'static>, body: &'static [S], label: Option<&'static str>, site: Rc<OsrSite>) -> Option<Code> {
    let (s0, e0, inclusive, ty) = bounds;
    let (slot, kind, body) = var_and_body(cx, s, pattern, Some(ty), body)?;
    Some(Box::new(move |it, b| {
        let lo = s0.get(it, b)? as i128;
        let hi = e0.get(it, b)? as i128 + inclusive as i128;
        range(it, b, (lo, hi, ty), (slot, kind), &body, label, &site)
    }))
}

/// Iterations `lo..hi` of a range loop; a hot loop goes on in machine code from its current counter.
fn range(it: &mut Interpreter, b: usize, (lo, hi, ty): (i128, i128, IntTy), (slot, kind): (Option<usize>, Kind), body: &Code, label: Option<&'static str>, site: &OsrSite) -> R {
    let mut i = lo;
    // a machine-code run that handed the loop back is not retried before one iteration here
    let mut fresh = true;
    while i < hi {
        it.poll_stop()?;
        if fresh && site.armed(it) {
            if let Some(next) = osr::enter_for(it, b, site, i, hi, ty)? {
                i = next;
                fresh = false;
                continue;
            }
        } else {
            fresh = true;
        }
        match slot {
            Some(s) if kind == Kind::Typed => typed::set_int(it, b + s, i as i64, ty),
            Some(s) => store(it, b + s, Value::Int(i, ty), kind),
            None => {}
        }
        if loop_exit(body(it, b), label)?.is_some() {
            break;
        }
        site.tick();
        i += 1;
    }
    Ok(Value::Unit)
}
