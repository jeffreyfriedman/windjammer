//! `match` in `--engine=resolved`: the walker's `exec_match` with a compiled scrutinee, guards and arm
//! bodies; patterns are the walker's own `match_pattern`, and each arm's bindings go to boxed locals
//! of the arm's scope (what the walker's `define` creates), released when the arm ends.
//!
//! Only a scrutinee that is not a place (`match m.get(&k)`, `match f(x)`, a literal...) is lowered:
//! matching a place binds by reference when it is reached through one, which the walker decides.
//! `match m.get(&k) { Some(v) => .., None => .. }` on a map looks the key up in place (`mapfast.rs`).

use super::compile::{Cx, E};
use super::expr::{expr, expr_eval, X};
use super::island::{self, Island};
use super::Code;
use crate::interpreter::engine::Interpreter;
use crate::interpreter::error::{panic_ctl, R};
use crate::interpreter::place::{deref_value, strip_refs};
use crate::interpreter::value::Value;
use crate::parser::{Expression, MatchArm, Pattern, Statement, UnaryOp};

struct Arm {
    pat: &'static Pattern<'static>,
    /// The arm's bindings: name -> slot.
    slots: Vec<(&'static str, usize)>,
    /// The slots hold the bound values themselves, not boxes (`reads_only`).
    plain: bool,
    guard: Option<Code>,
    body: Code,
}

/// `e` as the walker's `eval_raw`: lowered, else an island. The flag says the value may be a reference.
fn raw(cx: &mut Cx, e: E) -> Option<(Code, bool)> {
    // a boxed local as is (a lock guard stays a guard), as the walker reads a variable
    if let Expression::Identifier { name, .. } = e {
        if let Some(slot) = cx.local(name).filter(|s| cx.is_boxed(*s)) {
            let name: &'static str = name.as_str();
            return Some((Box::new(move |it, b| island::read_boxed_raw(it, b + slot, name)), true));
        }
    }
    if let Some(x) = expr(cx, e) {
        let r = x.is_raw();
        return Some((x.code(), r));
    }
    let island = Island::new(cx, &super::island::ast_text(&e));
    Some((Box::new(move |it, b| island.run(it, b, |it| it.eval_raw(e))), true))
}

/// A lowered `match`: `X::V` when no arm body can yield a reference (then `let c = match ..` keeps `c`
/// in a plain slot rather than a box), else `X::R`, the walker's `eval_raw` of the arm taken.
pub(super) fn match_stmt(cx: &mut Cx, value: E, arms: &'static [MatchArm<'static>]) -> Option<X> {
    if matches!(value, Expression::Unary { op: UnaryOp::MutRef, .. }) || Interpreter::is_place_expr(value) {
        return None;
    }
    let lookup = super::mapfast::map_get(cx, value);
    let opt_arms = lookup.is_some() && arms.iter().all(|a| opt_arm(a).is_some());
    let scrut = raw(cx, value)?.0;
    let mut by_ref = cx.it.fast_off("matchval");
    let mut compiled = Vec::with_capacity(arms.len());
    for arm in arms {
        cx.enter();
        let mut names = Vec::new();
        island::pattern_names(&arm.pattern, &mut names);
        // a bare `None` or unit-variant name is a value pattern to the walker, never a binding: no slot,
        // so the body's `None` (or variant) is the variant, not an unbound local
        names.retain(|n| !value_pattern(cx.it, &arm.pattern, n));
        // a map lookup's arm that only reads its binding keeps it unboxed (unless the body still
        // needs a box, which the compile fixpoint then gives it)
        let unboxed = opt_arms && !cx.it.fast_off("unboxed") && reads_only(arm.body, &names);
        let slots: Vec<(&'static str, usize)> =
            names.into_iter().map(|n| (n, if unboxed { cx.declare_local(n) } else { cx.declare_boxed(n) })).collect();
        let plain = unboxed && slots.iter().all(|(_, s)| !cx.is_boxed(*s));
        let guard = match arm.guard {
            Some(g) => Some(expr_eval(cx, g)?.code()),
            None => None,
        };
        let body = raw(cx, arm.body);
        cx.leave();
        let (body, r) = body?;
        by_ref |= r;
        compiled.push(Arm { pat: &arm.pattern, slots, plain, guard, body });
    }
    let fast = lookup.zip(arms.iter().map(opt_arm).collect::<Option<Vec<Opt>>>());
    let code: Code = Box::new(move |it, b| {
        it.fast.matchval += !by_ref as u64;
        if let Some((get, kinds)) = &fast {
            if let Some(found) = get.run(it, b)? {
                return opt_match(it, b, &compiled, kinds, found);
            }
        }
        let raw = scrut(it, b)?;
        let (v, place, by_ref) = match raw {
            Value::Ref(p) => {
                let p = it.chase(*p)?;
                (p.read()?, Some(p), true)
            }
            other => (other, None, false),
        };
        let v = deref_value(v)?;
        for arm in &compiled {
            let mut binds = Vec::new();
            if !it.match_pattern(arm.pat, &v, place.as_ref(), by_ref, &mut binds) {
                continue;
            }
            for (n, val) in binds {
                if let Some((_, s)) = arm.slots.iter().find(|(m, _)| *m == n) {
                    let v = if arm.plain { strip_refs(val)? } else { island::boxed(val) };
                    super::fast::set(it, b + s, v);
                }
            }
            if let Some(g) = &arm.guard {
                match g(it, b) {
                    Ok(Value::Bool(true)) => {}
                    Ok(_) => {
                        release(it, b, &arm.slots, &Ok(Value::Unit));
                        continue;
                    }
                    Err(e) => {
                        let r = Err(e);
                        release(it, b, &arm.slots, &r);
                        return r;
                    }
                }
            }
            let r = (arm.body)(it, b);
            release(it, b, &arm.slots, &r);
            return r;
        }
        Err(panic_ctl(format!("no match arm matched value of type `{}`", v.type_name())))
    });
    Some(if by_ref { X::R(code) } else { X::V(code) })
}

/// The walker's `pop_scope` for an arm: a panic poisons the lock guards its bindings hold, then
/// the bindings are released.
fn release(it: &mut Interpreter, b: usize, slots: &[(&'static str, usize)], r: &R) {
    if matches!(r, Err(crate::interpreter::error::Ctl::Err(e)) if e.kind == crate::interpreter::error::ErrorKind::Panic) {
        for (_, s) in slots {
            if let Value::Ref(p) = &it.rstack[b + s] {
                crate::interpreter::scope::poison_if_guard(&p.slot.borrow());
            }
        }
    }
    for (_, s) in slots {
        super::fast::set(it, b + s, Value::Unit);
    }
}

/// An arm of a `match` over an `Option` the fast path takes: `Some(x)`/`Some(_)`, `None`, `_`.
#[derive(Clone, Copy)]
enum Opt {
    Some(bool),
    None,
    Any,
}

fn opt_arm(arm: &MatchArm<'static>) -> Option<Opt> {
    use crate::parser::EnumPatternBinding as P;
    if arm.guard.is_some() {
        return None;
    }
    match &arm.pattern {
        Pattern::Wildcard => Some(Opt::Any),
        Pattern::EnumVariant(n, P::Single(_)) if n == "Some" || n == "Option::Some" => Some(Opt::Some(true)),
        Pattern::EnumVariant(n, P::Wildcard) if n == "Some" || n == "Option::Some" => Some(Opt::Some(false)),
        Pattern::EnumVariant(n, P::None) if n == "None" || n == "Option::None" => Some(Opt::None),
        // a bare `None` parses as an identifier, which the walker matches as the unit variant
        Pattern::Identifier(n) if n == "None" => Some(Opt::None),
        _ => None,
    }
}

/// The first arm `found` matches, run as the generic path runs it (binding boxed, released after).
fn opt_match(it: &mut Interpreter, b: usize, arms: &[Arm], kinds: &[Opt], found: Option<Value>) -> R {
    // test-only mutant (debug builds): `Some(_)` no longer matches, so the corpus must notice
    let wild = !(cfg!(debug_assertions) && it.jit_mutant.as_deref() == Some("mapget"));
    for (arm, k) in arms.iter().zip(kinds) {
        match (k, &found) {
            (Opt::Any, _) | (Opt::None, None) => {}
            (Opt::Some(false), Some(_)) if wild => {}
            (Opt::Some(true), Some(x)) => {
                if let Some((_, s)) = arm.slots.first() {
                    it.fast.unboxed += arm.plain as u64;
                    let v = if arm.plain { x.clone() } else { island::boxed(x.clone()) };
                    super::fast::set(it, b + s, v);
                }
            }
            _ => continue,
        }
        let r = (arm.body)(it, b);
        release(it, b, &arm.slots, &r);
        return r;
    }
    Err(panic_ctl("no match arm matched value of type `Option`".to_string()))
}

/// An arm body that only reads its bindings `names`: no call, closure, reference or write through a
/// place, and no binding assigned. What it reads through a binding cannot change while it runs, so the
/// bound value itself (not a box the walker's `define` would make) is what every read sees.
fn reads_only(e: E, names: &[&str]) -> bool {
    match e {
        Expression::Literal { .. } | Expression::Identifier { .. } => true,
        Expression::Binary { left, right, .. } => reads_only(left, names) && reads_only(right, names),
        Expression::Unary { op: UnaryOp::Deref | UnaryOp::Neg | UnaryOp::Not, operand, .. } => reads_only(operand, names),
        Expression::FieldAccess { object, .. } => reads_only(object, names),
        Expression::Block { statements, .. } => statements.iter().all(|s| stmt_reads_only(s, names)),
        _ => false,
    }
}

fn stmt_reads_only(s: &Statement<'static>, names: &[&str]) -> bool {
    match s {
        Statement::Expression { expr, .. } => reads_only(expr, names),
        Statement::Assignment { target: Expression::Identifier { name, .. }, value, .. } => !names.contains(&name.as_str()) && reads_only(value, names),
        Statement::If { condition, then_block, else_block, .. } => {
            reads_only(condition, names)
                && then_block.iter().all(|s| stmt_reads_only(s, names))
                && else_block.iter().flatten().all(|s| stmt_reads_only(s, names))
        }
        _ => false,
    }
}

/// Is `n` named in `p` only as an identifier pattern the walker matches as a value (`match_pattern`:
/// `None` or a known enum variant name), so the arm binds nothing by that name?
pub(super) fn value_pattern(it: &Interpreter, p: &'static Pattern<'static>, n: &str) -> bool {
    if n != "None" && !it.is_known_variant_name(n) {
        return false;
    }
    fn binds(p: &Pattern<'static>, n: &str) -> bool {
        use crate::parser::EnumPatternBinding as B;
        match p {
            // identifier-like patterns with this name are the value patterns themselves
            Pattern::Identifier(_) | Pattern::MutBinding(_) | Pattern::Ref(_) => false,
            Pattern::RefMut(m) => m == n,
            Pattern::Tuple(ps) => ps.iter().any(|q| binds(q, n)),
            Pattern::Or(ps) => ps.first().is_some_and(|q| binds(q, n)),
            Pattern::Reference(q) => binds(q, n),
            Pattern::EnumVariant(_, b) => match b {
                B::Single(m) => m == n,
                B::Tuple(ps) => ps.iter().any(|q| binds(q, n)),
                B::Struct(fs, _) => fs.iter().any(|(_, q)| binds(q, n)),
                _ => false,
            },
            Pattern::Wildcard | Pattern::Literal(_) | Pattern::Range { .. } => false,
        }
    }
    !binds(p, n)
}
