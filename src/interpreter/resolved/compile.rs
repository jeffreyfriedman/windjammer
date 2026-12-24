//! AST -> closure tree for `--engine=resolved`: the driver, slot typing and statements
//! (expressions are in `expr.rs`).
//!
//! Subset: parameters bound by name (no patterns, no `self`, no generics, not async/extern);
//! statements `let x [: T] = e` / `let _ = e`, assignment and compound assignment to a local,
//! `return`, `if`/`else`, `while`, `loop`, `for x in <iterable>`, `break [value]`, `continue`
//! (labels included), expression statements. Anything else returns `None` and the function runs
//! in the walker.
//!
//! Slot typing: a local whose every write provably stores an integer of one `small` width `T` is a
//! typed slot; reads of it compile to raw `i64` code (`typed.rs`). The proof is by construction:
//! each write site checks the static width of what it stores (`assign_ok`); a write that could
//! change the width (a literal that might not fit, another width, a non-integer) poisons the slot
//! and the function is compiled again with that slot untyped.

use super::expr::{self, X};
use super::island::{self, Island};
use super::fast::Cond;
use super::typed::{self, small, ICode, I};
use super::osr::{self, BlockInfo, OsrSite, Reg, SCode};
use super::{Body, Code, CompiledFn};
use crate::interpreter::engine::{FuncDef, Interpreter};
use crate::interpreter::error::{Ctl, R};
use crate::interpreter::eval_expr::stmt_loc;
use crate::interpreter::eval_stmt::loop_exit;
use crate::interpreter::int::IntTy;
use crate::interpreter::value::*;
use crate::parser::{BinaryOp, CompoundOp, Expression, Pattern, Statement, Type};
use crate::source_map::Location;
use std::collections::HashSet;
use std::rc::Rc;

pub(super) type E = &'static Expression<'static>;
pub(super) type S = &'static Statement<'static>;
type Loc = Option<&'static Location>;

pub(super) struct Cx<'a> {
    pub(super) it: &'a mut Interpreter,
    pub(super) module: usize,
    scopes: Vec<Vec<(&'static str, usize)>>,
    nslots: usize,
    /// Static width of each slot (`None`: any value).
    slot_ty: Vec<Option<IntTy>>,
    poison: &'a HashSet<usize>,
    conflicts: Vec<usize>,
    /// A `return` whose value is not a typed integer was compiled (no typed body).
    untyped_return: bool,
    /// Boxed locals (named by a walker island, see `island.rs`), and those found to need it.
    boxed: &'a HashSet<usize>,
    need: Vec<usize>,
    /// The function's declared return type (the walker's `scope.ret_ty` inside islands).
    pub(super) ret: Option<&'static Type>,
    /// The impl's type (the walker's `scope.self_ty` inside islands).
    pub(super) self_ty: Option<Rc<str>>,
    /// The walker hands this function's tail an expected type at entry (see `needs_hint`).
    tail_hint: bool,
    /// Statement codes of loop bodies, for machine-code loops to come back to (`osr.rs`).
    pub(super) reg: Rc<Reg>,
    /// Loops enclosing the statement being compiled.
    loop_depth: usize,
    /// Register every statement of the unit, not only those inside loops: a function unit (`jit/osr.rs`
    /// `enter_body`) resumes in the closures at any statement of the body.
    record_all: bool,
    /// Locals a `let` declared with a builtin map or set type (`builtin_collection`).
    collections: Vec<usize>,
    /// Compiling a closure body (its closures keep the walker's island: they need the call's type parameters).
    pub(super) closure_body: bool,
    /// Declared types of slots: parameters and `let`s with a type annotation (`formut.rs` reads them).
    decl: Vec<(usize, &'static Type)>,
}

impl Cx<'_> {
    pub(super) fn local(&self, name: &str) -> Option<usize> {
        self.scopes.iter().rev().flat_map(|s| s.iter().rev()).find(|(n, _)| *n == name).map(|(_, i)| *i)
    }
    /// The declared type of `slot` (a parameter's, or a `let`'s annotation), if any.
    pub(super) fn decl_ty(&self, slot: usize) -> Option<&'static Type> {
        self.decl.iter().rev().find(|(s, _)| *s == slot).map(|(_, t)| *t)
    }
    pub(super) fn slot_ty(&self, slot: usize) -> Option<IntTy> {
        self.slot_ty[slot]
    }
    /// Does `slot` always hold a builtin map or set (directly or behind references)? Its `let`
    /// declared one (the compiler checked the program) and no user type takes the name. Such a
    /// receiver has no user methods (`find_user_method` looks only at structs and enums), so no call
    /// on it takes a place argument by `&mut`.
    pub(super) fn builtin_collection(&self, slot: usize) -> bool {
        self.collections.contains(&slot) && !self.it.fast_off("collectionargs")
    }
    /// Remember a `let` of a builtin map or set type (`builtin_collection`).
    fn note_collection(&mut self, slot: Option<usize>, ty: Option<&'static Type>) {
        if let (Some(s), Some(Type::Parameterized(t, _))) = (slot, ty) {
            let user = self.it.structs.contains_key(t.as_str()) || self.it.enums.contains_key(t.as_str());
            if matches!(t.as_str(), "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet") && !user {
                self.collections.push(s);
            }
        }
    }
    pub(super) fn declare(&mut self, name: &'static str, ty: Option<IntTy>) -> usize {
        let i = self.nslots;
        self.nslots += 1;
        self.slot_ty.push(ty.filter(|t| small(*t) && !self.poison.contains(&i) && !self.boxed.contains(&i)));
        self.scopes.last_mut().expect("scope").push((name, i));
        i
    }
    /// Compile a loop body (its statements are registered for machine-code loops to resume at).
    pub(super) fn in_loop<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.loop_depth += 1;
        let r = f(self);
        self.loop_depth -= 1;
        r
    }
    /// Is the statement being compiled registered for machine code (inside a loop, or a function unit's body)?
    pub(super) fn recording(&self) -> bool {
        self.loop_depth > 0 || self.record_all
    }
    /// Open / close a name scope (a `match` arm).
    pub(super) fn enter(&mut self) {
        self.scopes.push(Vec::new());
    }
    pub(super) fn leave(&mut self) {
        self.scopes.pop();
    }
    pub(super) fn declare_boxed(&mut self, name: &'static str) -> usize {
        let i = self.declare(name, None);
        self.need_box(i);
        i
    }
    /// Declare a local (`ty`: a static integer width, if any).
    pub(super) fn declare_local(&mut self, name: &'static str) -> usize {
        self.declare(name, None)
    }
    pub(super) fn nslots(&self) -> usize {
        self.nslots
    }
    /// Boxed slots of the innermost name scope (to poison on a panic).
    pub(super) fn boxed_here(&self) -> Vec<usize> {
        self.boxed_in_scope()
    }
    pub(super) fn is_boxed(&self, slot: usize) -> bool {
        self.boxed.contains(&slot)
    }
    /// `slot` must be boxed (the function is compiled again if it is not yet).
    pub(super) fn need_box(&mut self, slot: usize) {
        if !self.boxed.contains(&slot) {
            self.need.push(slot);
        }
    }
    /// Is `e` a bare read of a boxed local (which may hold a reference)?
    pub(super) fn boxed_ident(&self, e: E) -> bool {
        matches!(e, Expression::Identifier { name, .. } if self.local(name).is_some_and(|s| self.is_boxed(s)))
    }
    /// Every local declared so far and still in scope (shadowed ones too), in declaration order.
    pub(super) fn all_locals(&self) -> Vec<(&'static str, usize)> {
        self.scopes.iter().flatten().copied().collect()
    }
    /// The visible locals among `names`, in declaration order.
    pub(super) fn visible_locals(&self, names: &HashSet<&str>) -> Vec<(&'static str, usize)> {
        let mut v: Vec<(&'static str, usize)> = Vec::new();
        for n in names {
            if let Some(s) = self.local(n) {
                let name = self.scopes.iter().flatten().find(|(_, i)| *i == s).map(|(m, _)| *m).expect("declared");
                v.push((name, s));
            }
        }
        v.sort_by_key(|(_, s)| *s);
        v
    }
    /// Boxed slots declared in the innermost name scope.
    fn boxed_in_scope(&self) -> Vec<usize> {
        self.scopes.last().map(|s| s.iter().map(|(_, i)| *i).filter(|i| self.is_boxed(*i)).collect()).unwrap_or_default()
    }
    /// Does storing a value of static width `rhs` (`None`: not a typed integer; with its value
    /// when constant) into typed `slot` keep the slot's width, for `=` (`op` `None`) or `op=`?
    /// Records a conflict (the slot is untyped on the next compile) when it does not.
    fn assign_ok(&mut self, slot: usize, rhs: Option<(IntTy, Option<i64>)>, op: Option<BinaryOp>) -> bool {
        let Some(t) = self.slot_ty[slot] else { return false };
        let full = t.min() <= i64::MIN as i128 && t.max() >= i64::MAX as i128;
        let ok = match (rhs, op) {
            (None, _) => false,
            // `retag`: a literal adopts the slot's width when it fits
            (Some((u, k)), None) => u == t || (u == IntTy::Lit && (full || k.is_some_and(|k| t.fits(k as i128)))),
            (Some((u, _)), Some(op)) => typed::result_ty(op, t, u) == Some(t),
        };
        if !ok {
            self.conflicts.push(slot);
        }
        ok
    }
}

/// Can `f` run as one machine-code unit (`jit/osr.rs::enter_body`)? No declared return (the unit drops the
/// body's tail value, `finish_value` makes the result `Unit` anyway), a loop in the body, and it is not `main`
/// (called once, never hot).
pub(super) fn fn_unit_ok(f: &FuncDef) -> bool {
    fn loops(list: &[S]) -> bool {
        list.iter().any(|s| match s {
            Statement::While { .. } | Statement::For { iterable: Expression::Range { .. }, .. } => true,
            Statement::If { then_block, else_block, .. } => loops(then_block) || else_block.as_deref().is_some_and(loops),
            _ => false,
        })
    }
    cfg!(feature = "jit") && f.ret.is_none() && f.name != "main" && loops(f.body)
}

pub(super) fn compile_fn(it: &mut Interpreter, f: &Rc<FuncDef>) -> Option<CompiledFn> {
    if f.is_extern || f.is_async || !f.type_params.is_empty() {
        return None;
    }
    let has_self = has_self(f);
    if f.params.iter().enumerate().any(|(i, p)| (p.name == "self" && !(i == 0 && has_self)) || !matches!(p.pattern, None | Some(Pattern::Identifier(_)))) {
        return None;
    }
    // a parameter the body mutates holds a `&mut` place (inferred `&mut`): boxed. `self` (slot 0 of
    // a method) is always boxed: it may be the receiver's place.
    let mutated = it.param_mutation(f);
    let shift = has_self as usize;
    let mut boxed: HashSet<usize> = mutated.iter().enumerate().filter(|(_, m)| **m).map(|(i, _)| i + shift).collect();
    if has_self {
        boxed.insert(0);
    }
    let unit = Unit { module: f.module, ret: f.ret, self_ty: f.self_ty.clone(), tail_hint: tail_hint(f), closure_body: false, record_all: fn_unit_ok(f) };
    fixpoint(it, &unit, boxed, |cx| compile_with(cx, f))
}

/// What a compilation unit (a function or a closure body) hands its `Cx`.
pub(super) struct Unit {
    pub(super) module: usize,
    pub(super) ret: Option<&'static Type>,
    pub(super) self_ty: Option<Rc<str>>,
    pub(super) tail_hint: bool,
    /// The unit is a closure body (see `Cx::closure_body`).
    pub(super) closure_body: bool,
    /// Register every statement of the body (a function that can run as one machine-code unit).
    pub(super) record_all: bool,
}

/// Compile with `body` until slot typing and boxing are stable: a conflicting write poisons a typed
/// slot, an island naming a local boxes it, and the unit is compiled again.
pub(super) fn fixpoint<T>(it: &mut Interpreter, u: &Unit, mut boxed: HashSet<usize>, mut body: impl FnMut(&mut Cx) -> Option<T>) -> Option<T> {
    let mut poison = HashSet::new();
    loop {
        let mut cx = Cx {
            it: &mut *it,
            module: u.module,
            scopes: vec![Vec::new()],
            nslots: 0,
            slot_ty: Vec::new(),
            poison: &poison,
            conflicts: Vec::new(),
            untyped_return: false,
            boxed: &boxed,
            need: Vec::new(),
            ret: u.ret,
            self_ty: u.self_ty.clone(),
            tail_hint: u.tail_hint,
            reg: Rc::new(Reg::default()),
            loop_depth: 0,
            record_all: u.record_all,
            collections: Vec::new(),
            closure_body: u.closure_body,
            decl: Vec::new(),
        };
        let r = body(&mut cx);
        cx.reg.finish(&cx.slot_ty, cx.boxed);
        let conflicts = std::mem::take(&mut cx.conflicts);
        let need = std::mem::take(&mut cx.need);
        if (conflicts.is_empty() && need.is_empty()) || r.is_none() {
            let reg = cx.reg.clone();
            if r.is_some() {
                it.osr_regs.push(reg);
            }
            return r;
        }
        poison.extend(conflicts);
        boxed.extend(need);
    }
}

fn compile_with(cx: &mut Cx, f: &Rc<FuncDef>) -> Option<CompiledFn> {
    let param_int: Vec<Option<IntTy>> =
        f.params.iter().map(|p| IntTy::from_type(&p.type_).filter(|t| *t != IntTy::Lit)).collect();
    let params: Vec<usize> = f.params.iter().zip(&param_int).map(|(p, t)| cx.declare(p.name.as_str(), *t)).collect();
    cx.decl.extend(params.iter().zip(f.params).map(|(s, p)| (*s, &p.type_)));
    let param_typed = params.iter().map(|s| cx.slot_ty[*s].is_some()).collect();
    let ret_int = f.ret.and_then(IntTy::from_type).filter(|t| *t != IntTy::Lit);
    let typed_ret = ret_int.filter(|t| small(*t));
    let site_names: Vec<(&'static str, usize)> = f.params.iter().zip(&params).map(|(p, s)| (p.name.as_str(), *s)).collect();
    let (mut init, tail) = stmt_list(cx, f.body, typed_ret.is_some())?;
    // boxed parameters move into walker slots before the body runs
    let boxed_params: Vec<usize> = params.iter().copied().filter(|s| cx.is_boxed(*s)).collect();
    let mut prologue: Option<Code> = None;
    if !boxed_params.is_empty() {
        let bp = boxed_params.clone();
        let p: Code = Box::new(move |it, b| {
            for s in &bp {
                let v = std::mem::replace(&mut it.rstack[b + s], Value::Unit);
                it.rstack[b + s] = island::boxed(v);
            }
            Ok(Value::Unit)
        });
        // a function unit enters after the prologue (its parameters are walker slots by then): the hook runs it
        if cx.record_all {
            prologue = Some(p);
        } else {
            init.insert(0, Step::Code(None, osr::share(p)));
        }
    }
    // a panic leaving the function poisons the lock guards its variables hold (the walker's `exit_scope_vars`)
    let top = cx.boxed_in_scope();
    let body = match (typed_ret, tail) {
        (Some(t), Some((loc, Tail::Int(i, u)))) if !cx.untyped_return => Body::I(poisoning_i(typed_seq(init, u, loc, i.into_code()), top), u, t),
        (_, tail) if cx.record_all => {
            // the whole body as one machine-code unit once the function is hot (`osr::enter_body`), after the prologue
            let site = Rc::new(OsrSite::body(f.body, site_names, Rc::downgrade(&cx.reg)));
            cx.reg.set_body_site(&site);
            let rest = seq(init, tail.map(|(l, t)| (l, t.code())));
            Body::V(poisoning(
                Box::new(move |it, b| {
                    // The prologue (boxing of parameters) must run BEFORE the unit is entered: a unit entered first
                    // sees raw values for boxed names and loses their cells (jit_fnunit_param_writes.wj and
                    // jit_fnunit_boxed_params.wj fail without this order).
                    if let Some(p) = &prologue {
                        p(it, b)?;
                    }
                    if site.armed(it) {
                        if osr::enter_body(it, b, &site)? {
                            return Ok(Value::Unit);
                        }
                    } else {
                        site.tick();
                    }
                    rest(it, b)
                }),
                top,
            ))
        }
        (_, tail) => Body::V(poisoning(seq(init, tail.map(|(l, t)| (l, t.code()))), top)),
    };
    let scalar = cx.slot_ty.iter().all(|t| t.is_some());
    let params_boxed: Vec<bool> = params.iter().map(|s| cx.is_boxed(*s)).collect();
    Some(CompiledFn {
        nslots: cx.nslots,
        params,
        param_int,
        param_typed,
        param_boxed: params_boxed,
        ret_int,
        scalar,
        names: cx.all_locals(),
        tail_hint: cx.tail_hint,
        #[cfg(feature = "jit")]
        calls: std::cell::Cell::new(0),
        #[cfg(feature = "jit")]
        jit: std::cell::OnceCell::new(),
        body,
        unit_reg: cx.record_all.then(|| Rc::downgrade(&cx.reg)),
    })
}

/// The last statement of a list: a typed integer expression, or code (`Raw`: its value may be a
/// reference, as the walker's `eval_raw` of a method call / block / island).
enum Tail {
    Int(I, IntTy),
    Code(Code),
    Raw(Code),
}

impl Tail {
    fn code(self) -> Code {
        match self {
            Tail::Int(i, t) => X::I(i, t).code(),
            Tail::Code(c) | Tail::Raw(c) => c,
        }
    }
    fn is_raw(&self) -> bool {
        matches!(self, Tail::Raw(_))
    }
}

/// A statement before the tail: code, or (in a typed body) `if c { return v }` with a typed `v`,
/// which the typed body runs as an early exit instead of unwinding a `Ctl::Return`.
enum Step {
    Code(Loc, SCode),
    Guard { loc: Loc, cond: Cond, rloc: Loc, val: I, w: IntTy },
}

impl Step {
    fn code(self) -> (Loc, SCode) {
        match self {
            Step::Code(l, c) => (l, c),
            Step::Guard { loc, cond, rloc, val, w } => (
                loc,
                Rc::new(move |it: &mut Interpreter, b: usize| {
                    if cond(it, b)? {
                        it.mark(rloc);
                        return Err(Ctl::Return(Value::Int(val.get(it, b)? as i128, w)));
                    }
                    Ok(Value::Unit)
                }),
            ),
        }
    }
}

type Init = Vec<Step>;

/// `if c { return e }` (no `else`) as a `Step::Guard` when `e` is a typed integer.
fn guard(cx: &mut Cx, s: S) -> Option<Step> {
    let Statement::If { condition, then_block, else_block: None, .. } = s else { return None };
    let [r @ Statement::Return { value: Some(e), .. }] = then_block.as_slice() else { return None };
    if cx.needs_hint(e) || cx.boxed_ident(e) {
        return None;
    }
    let cond = expr::cond(cx, condition, "if", true)?;
    cx.scopes.push(Vec::new());
    let v = expr::expr(cx, e);
    cx.scopes.pop();
    let (loc, rloc) = (stmt_loc(s), stmt_loc(r));
    Some(match v? {
        X::I(val, w) => Step::Guard { loc, cond, rloc, val, w },
        x => {
            cx.untyped_return = true;
            let v = x.clean().code();
            Step::Code(
                loc,
                Rc::new(move |it: &mut Interpreter, b: usize| {
                    if cond(it, b)? {
                        it.mark(rloc);
                        return Err(Ctl::Return(v(it, b)?));
                    }
                    Ok(Value::Unit)
                }),
            )
        }
    })
}

/// Could the walker hand `e` an expected type when a `let x: T` / `return` / tail evaluates it
/// (`expect_type_of`: calls, and `parse_string` under `?` or in a `match` block)?
fn hinted(e: E) -> bool {
    matches!(e, Expression::Call { .. } | Expression::MethodCall { .. } | Expression::TryOp { .. } | Expression::Block { .. })
}

/// A method with a `self` receiver (slot 0).
pub(super) fn has_self(f: &FuncDef) -> bool {
    f.params.first().is_some_and(|p| p.name == "self")
}

/// Does the walker set the tail's expected type at entry (`expect_tail_type`)?
fn tail_hint(f: &FuncDef) -> bool {
    f.ret.is_some() && matches!(f.body.last(), Some(Statement::Expression { expr, .. }) if hinted(expr))
}

impl Cx<'_> {
    /// Must a compiled `let x: T = e` / `return e` replay the walker's `expect_type_of(e, T)`? The
    /// hint is a single pending slot: it matters for walker code inside `e` (a block's islands), and
    /// for the tail hint set at entry, which every intervening setter clobbers. A compiled call to a
    /// non-generic function never reads it.
    fn needs_hint(&self, e: E) -> bool {
        // `x.into()` reads the declared type (which `From` impl) at its call site, and `xs.iter().sum()` its width
        // (an empty f32 sum is -0.0 at f32)
        matches!(e, Expression::Block { .. })
            || matches!(e, Expression::MethodCall { method, type_args: None, .. } if matches!(method.as_str(), "into" | "sum"))
            || (self.tail_hint && hinted(e))
    }
}

/// Every statement of a list but the last, and the last one (in value position).
fn stmt_list(cx: &mut Cx, list: &'static [S], guards: bool) -> Option<(Init, Option<(Loc, Tail)>)> {
    let Some((last, init)) = list.split_last() else { return Some((Vec::new(), None)) };
    let mut steps = Vec::with_capacity(init.len());
    for s in init {
        match if guards { guard(cx, s) } else { None } {
            Some(g) => steps.push(g),
            None => {
                let c = osr::share(stmt(cx, s)?);
                if cx.loop_depth > 0 || cx.record_all {
                    cx.reg.record_stmt(s, &c);
                }
                steps.push(Step::Code(stmt_loc(s), c))
            }
        }
        // after the statement is compiled: its call's registration (`expr.rs::call`) names the callee
        if cx.loop_depth > 0 && cx.it.jit_inline_step {
            osr::note_step_call(cx, s);
        }
    }
    let init = steps;
    let tail = match last {
        Statement::Expression { expr: e, .. } if !cx.boxed_ident(e) => match expr::expr(cx, e) {
            Some(X::I(i, t)) => Tail::Int(i, t),
            Some(x @ X::R(_)) => Tail::Raw(x.code()),
            Some(x) => Tail::Code(x.code()),
            None => stmt_tail(cx, last)?,
        },
        s => stmt_tail(cx, s)?,
    };
    // inside a loop the tail is shared with the registry (its value is never used there)
    let tail = match tail {
        t if cx.loop_depth == 0 && !cx.record_all => t,
        t => {
            let raw = t.is_raw();
            let c = osr::share(t.code());
            cx.reg.record_stmt(last, &c);
            let fwd: Code = Box::new(move |it, b| c(it, b));
            if raw { Tail::Raw(fwd) } else { Tail::Code(fwd) }
        }
    };
    if cx.loop_depth > 0 && cx.it.jit_inline_step {
        osr::note_step_call(cx, last);
    }
    Some((init, Some((stmt_loc(last), tail))))
}

/// The walker marks every statement's location before executing it.
fn seq(init: Init, tail: Option<(Loc, Code)>) -> Code {
    let init: Vec<(Loc, SCode)> = init.into_iter().map(Step::code).collect();
    let Some((lloc, lc)) = tail else { return Box::new(|_, _| Ok(Value::Unit)) };
    Box::new(move |it, b| {
        for (loc, c) in &init {
            it.mark(*loc);
            c(it, b)?;
        }
        it.mark(lloc);
        lc(it, b)
    })
}

/// A typed body; guards returning the tail's width `u` exit with their value directly.
fn typed_seq(init: Init, u: IntTy, lloc: Loc, lc: ICode) -> ICode {
    let init: Vec<Step> = init.into_iter().map(|s| match s {
        Step::Guard { w, .. } if w == u => s,
        s => {
            let (l, c) = s.code();
            Step::Code(l, c)
        }
    }).collect();
    Box::new(move |it, b| {
        for s in &init {
            match s {
                Step::Code(loc, c) => {
                    it.mark(*loc);
                    c(it, b)?;
                }
                Step::Guard { loc, cond, rloc, val, .. } => {
                    it.mark(*loc);
                    if cond(it, b)? {
                        it.mark(*rloc);
                        return val.get(it, b);
                    }
                }
            }
        }
        it.mark(lloc);
        lc(it, b)
    })
}

/// A nested block: its own name scope (slots are never reused, so no runtime work).
pub(super) fn block(cx: &mut Cx, list: &'static [S]) -> Option<Code> {
    block_x(cx, list).map(X::code)
}

/// A nested block as a value (`X::R` when its tail may yield a reference).
pub(super) fn block_x(cx: &mut Cx, list: &'static [S]) -> Option<X> {
    cx.scopes.push(Vec::new());
    let r = stmt_list(cx, list, false).map(|(init, tail)| {
        let raw = tail.as_ref().is_some_and(|(_, t)| t.is_raw());
        (seq(init, tail.map(|(l, t)| (l, t.code()))), raw)
    });
    if cx.loop_depth > 0 || cx.record_all {
        cx.reg.record_block(list, BlockInfo { poison: cx.boxed_in_scope(), clear: scope_clear(cx) });
    }
    let r = r.and_then(|(c, raw)| Some((scoped(cx, Some(c))?, raw)));
    cx.scopes.pop();
    let (c, raw) = r?;
    Some(if raw { X::R(c) } else { X::V(c) })
}

/// A loop body for a form that releases the body's locals itself, after the turn's last step (`forloop::write_back`
/// stores the variable first, as the walker's `run_iteration_wb` does before its `pop_scope`): the body's code
/// unreleased, its name scope's locals and what releasing them takes. Registered as `block_x` registers a block.
pub(super) fn block_open(cx: &mut Cx, list: &'static [S]) -> Option<(Code, Vec<(&'static str, usize)>, BlockInfo)> {
    cx.scopes.push(Vec::new());
    let r = stmt_list(cx, list, false).map(|(init, tail)| seq(init, tail.map(|(l, t)| (l, t.code()))));
    let info = BlockInfo { poison: cx.boxed_in_scope(), clear: scope_clear(cx) };
    if cx.loop_depth > 0 || cx.record_all {
        cx.reg.record_block(list, BlockInfo { poison: info.poison.clone(), clear: info.clear.clone() });
    }
    let names = cx.scopes.pop().unwrap_or_default();
    Some((r?, names, info))
}

/// The untyped locals of the innermost name scope (released when it ends).
pub(super) fn scope_clear(cx: &Cx) -> Vec<usize> {
    cx.scopes.last().map(|s| s.iter().map(|(_, i)| *i).filter(|i| cx.slot_ty(*i).is_none()).collect()).unwrap_or_default()
}

/// The walker's `pop_scope` for the innermost name scope: a panic poisons the lock guards its boxed
/// locals hold, then its locals are released (guards unlock, `Rc` counts drop) however it exits.
/// Typed slots hold plain integers and are skipped.
pub(super) fn scoped(cx: &Cx, c: Option<Code>) -> Option<Code> {
    let c = c?;
    let poison = cx.boxed_in_scope();
    let clear = scope_clear(cx);
    if clear.is_empty() {
        return Some(c);
    }
    Some(Box::new(move |it, b| {
        let r = c(it, b);
        if is_panic(&r) {
            poison_slots(it, b, &poison);
        }
        for s in &clear {
            super::fast::set(it, b + s, Value::Unit);
        }
        r
    }))
}

/// A panic leaving the function poisons the lock guards its boxed locals hold.
fn poisoning(c: Code, slots: Vec<usize>) -> Code {
    if slots.is_empty() {
        return c;
    }
    Box::new(move |it, b| {
        let r = c(it, b);
        if is_panic(&r) {
            poison_slots(it, b, &slots);
        }
        r
    })
}

fn poisoning_i(c: ICode, slots: Vec<usize>) -> ICode {
    if slots.is_empty() {
        return c;
    }
    Box::new(move |it, b| {
        let r = c(it, b);
        if is_panic(&r) {
            poison_slots(it, b, &slots);
        }
        r
    })
}

fn is_panic<T>(r: &R<T>) -> bool {
    matches!(r, Err(Ctl::Err(e)) if e.kind == crate::interpreter::error::ErrorKind::Panic)
}

fn poison_slots(it: &mut Interpreter, b: usize, slots: &[usize]) {
    for s in slots {
        if let Value::Ref(p) = &it.rstack[b + s] {
            crate::interpreter::scope::poison_if_guard(&p.slot.borrow());
        }
    }
}

/// A statement in value position (a list's last): an `if` whose branches may yield references, or an
/// island of a value-producing statement, is `Tail::Raw`.
fn stmt_tail(cx: &mut Cx, s: S) -> Option<Tail> {
    if let Statement::If { condition, then_block, else_block, .. } = s {
        if let Some(c) = expr::cond(cx, condition, "if", true) {
            let t = block_x(cx, then_block);
            let e = match else_block {
                Some(eb) => block_x(cx, eb).map(Some),
                None => Some(None),
            };
            if let (Some(t), Some(e)) = (t, e) {
                let raw = t.is_raw() || e.as_ref().is_some_and(X::is_raw);
                let (t, e) = (t.code(), e.map(X::code));
                let code: Code = Box::new(move |it, b| match c(it, b)? {
                    true => t(it, b),
                    false => match &e {
                        Some(e) => e(it, b),
                        None => Ok(Value::Unit),
                    },
                });
                return Some(if raw { Tail::Raw(code) } else { Tail::Code(code) });
            }
        }
    }
    // a lowered `match` yields its arm body's `eval_raw` value: raw unless no arm can yield a reference
    let native = match s {
        Statement::Match { value, arms, .. } => super::matching::match_stmt(cx, value, arms),
        _ => stmt_native(cx, s).map(X::V),
    };
    let island = native.is_none();
    let (code, lowered_raw) = match native {
        Some(x) => {
            let r = x.is_raw();
            (x.code(), r)
        }
        None => (stmt_island(cx, s)?, false),
    };
    let valued = matches!(s, Statement::Expression { .. } | Statement::If { .. } | Statement::Match { .. } | Statement::Loop { .. });
    let raw = (island && valued) || lowered_raw;
    Some(if raw { Tail::Raw(code) } else { Tail::Code(code) })
}

/// A statement: lowered when the compiler can, else a walker island (`island.rs`). Only `defer` and a body `use`
/// (which act on the walker frame) are refused: the function then runs in the walker.
fn stmt(cx: &mut Cx, s: S) -> Option<Code> {
    if let Some(c) = super::mapfast::insert_stmt(cx, s) {
        return Some(c);
    }
    if let Some(c) = super::strfast::push_str_stmt(cx, s) {
        return Some(c);
    }
    if let Some(c) = stmt_native(cx, s) {
        return Some(c);
    }
    stmt_island(cx, s)
}

fn stmt_island(cx: &mut Cx, s: S) -> Option<Code> {
    // `defer` registers on the walker frame and a body `use` switches the frame's module: neither can live in an island
    if matches!(s, Statement::Defer { .. } | Statement::Use { .. }) {
        return None;
    }
    if matches!(s, Statement::Return { .. }) {
        cx.untyped_return = true;
    }
    let island = Island::new(cx, &super::island::ast_text(&s));
    let mut names = Vec::new();
    match s {
        Statement::Let { pattern, .. } => {
            island::pattern_names(pattern, &mut names);
            // a name the walker matches as a value (a unit variant or `None`) inside a compound pattern binds nothing:
            // no slot, so the name still reaches the local or the variant it named before the `let`
            // (docs/design/interp-soundness/declared-type-guards.md); a lone identifier pattern is bound directly
            if !matches!(pattern, Pattern::Identifier(_) | Pattern::MutBinding(_)) && !cx.it.mutant("letvalpat") {
                names.retain(|n| !super::matching::value_pattern(cx.it, pattern, n));
            }
        }
        Statement::Const { name, .. } | Statement::Static { name, .. } => names.push(name.as_str()),
        _ => {}
    }
    let declares: Vec<(&'static str, usize)> = names.into_iter().map(|n| (n, cx.declare_boxed(n))).collect();
    if let (Statement::Let { pattern: Pattern::Identifier(_) | Pattern::MutBinding(_), type_, .. }, [(_, slot)]) = (s, declares.as_slice()) {
        cx.note_collection(Some(*slot), type_.as_ref());
        if let Some(t) = type_ {
            cx.decl.push((*slot, t));
        }
    }
    if let (Statement::Let { pattern: Pattern::Identifier(_) | Pattern::MutBinding(_), .. }, [(_, slot)], true) = (s, declares.as_slice(), cx.loop_depth > 0 || cx.record_all) {
        cx.reg.record_let(s, *slot);
    }
    let island = island.declaring(declares);
    Some(Box::new(move |it, b| island.run(it, b, |it| it.exec_stmt(s))))
}

fn stmt_native(cx: &mut Cx, s: S) -> Option<Code> {
    let code: Code = match s {
        Statement::Expression { expr: e, .. } if !cx.boxed_ident(e) => expr::expr(cx, e)?.code(),
        Statement::Let { pattern, type_, value, else_block: None, .. } => {
            let name = match pattern {
                Pattern::Identifier(n) | Pattern::MutBinding(n) => Some(n.as_str()),
                Pattern::Wildcard => None,
                _ => return None,
            };
            let v = expr::expr(cx, value)?;
            let code = if v.is_raw() { raw_let(cx, name, type_.as_ref(), v) } else { let_stmt(cx, name, type_.as_ref(), v) };
            if let (Some(n), true) = (name, cx.loop_depth > 0 || cx.record_all) {
                cx.reg.record_let(s, cx.local(n)?);
            }
            if let (Some(n), Some(t)) = (name, type_) {
                let slot = cx.local(n)?;
                cx.decl.push((slot, t));
            }
            match type_ {
                Some(t) if cx.needs_hint(value) => Box::new(move |it, b| {
                    it.expect_type_of(value, t);
                    code(it, b)
                }),
                _ => code,
            }
        }
        Statement::Assignment { target, value, compound_op, .. } => {
            if let Some(c) = super::place::assign(cx, target, value, *compound_op) {
                return Some(c);
            }
            let Expression::Identifier { name, location } = target else { return None };
            let slot = cx.local(name)?;
            // boxed locals may hold `&mut` places / guards: assignments to or from them are the walker's
            if cx.is_boxed(slot) || cx.boxed_ident(value) {
                return None;
            }
            let v = expr::expr(cx, value)?;
            if v.is_raw() {
                // may store a guard / rebind to a reference: the boxed path (next compile)
                cx.need_box(slot);
                return None;
            }
            assign(cx, slot, v, *compound_op, location.as_ref())
        }
        Statement::Return { value, .. } => match value {
            Some(e) if cx.boxed_ident(e) => return None,
            Some(e) => match expr::expr(cx, e)? {
                X::I(i, t) if !(cx.ret.is_some() && cx.needs_hint(e)) => {
                    Box::new(move |it, b| Err(Ctl::Return(Value::Int(i.get(it, b)? as i128, t))))
                }
                x => {
                    cx.untyped_return = true;
                    let v = x.clean().code();
                    match cx.ret {
                        Some(rt) if cx.needs_hint(e) => Box::new(move |it, b| {
                            it.expect_type_of(e, rt);
                            Err(Ctl::Return(v(it, b)?))
                        }),
                        _ => Box::new(move |it, b| Err(Ctl::Return(v(it, b)?))),
                    }
                }
            },
            None => {
                cx.untyped_return = true;
                Box::new(|_, _| Err(Ctl::Return(Value::Unit)))
            }
        },
        Statement::If { condition, then_block, else_block, .. } => {
            let c = expr::cond(cx, condition, "if", true)?;
            let t = block(cx, then_block)?;
            let e = match else_block {
                Some(eb) => Some(block(cx, eb)?),
                None => None,
            };
            Box::new(move |it, b| match c(it, b)? {
                true => t(it, b),
                false => match &e {
                    Some(e) => e(it, b),
                    None => Ok(Value::Unit),
                },
            })
        }
        Statement::While { condition, body, label, .. } => {
            let site = Rc::new(OsrSite::new(s, cx.all_locals(), Rc::downgrade(&cx.reg)));
            let c = expr::cond(cx, condition, "while", false)?;
            let list: &'static [S] = body;
            let body = cx.in_loop(|cx| block(cx, body))?;
            // the deferral rule (`WJ_JIT_INLINE_STEP`): a loop calling a function machine code may inline is tried
            // at its first iteration, so the callee's own loops never get hot and compile first
            if cx.it.jit_inline_step && cx.reg.has_step_call(list) {
                site.prime(cx.it);
            }
            let label: Option<&'static str> = label.as_deref();
            Box::new(move |it, b| {
                // a machine-code run that stopped at the head is not retried before the condition
                let mut fresh = true;
                loop {
                    it.poll_stop()?;
                    if fresh && site.armed(it) {
                        match osr::enter(it, b, &site) {
                            Ok(ran) => fresh = !ran,
                            Err(e) => match loop_exit(Err(e), label)? {
                                Some(_) => break,
                                None => fresh = false,
                            },
                        }
                    } else {
                        fresh = true;
                    }
                    if !c(it, b)? {
                        break;
                    }
                    if loop_exit(body(it, b), label)?.is_some() {
                        break;
                    }
                    site.tick();
                }
                Ok(Value::Unit)
            })
        }
        Statement::Loop { body, label, .. } => {
            let body = block(cx, body)?;
            let label: Option<&'static str> = label.as_deref();
            Box::new(move |it, b| loop {
                it.poll_stop()?;
                if let Some(v) = loop_exit(body(it, b), label)? {
                    return Ok(v);
                }
            })
        }
        Statement::For { pattern, iterable, body, label, .. } => super::forloop::for_stmt(cx, s, pattern, iterable, body, label.as_deref())?,
        Statement::Break { label, value, .. } => {
            let v = match value {
                Some(e) => Some(expr::expr(cx, e)?.clean().code()),
                None => None,
            };
            let label = label.clone();
            Box::new(move |it, b| {
                let value = match &v {
                    Some(v) => v(it, b)?,
                    None => Value::Unit,
                };
                Err(Ctl::Break(Box::new((label.clone(), value))))
            })
        }
        Statement::Continue { label, .. } => {
            let label = label.clone();
            Box::new(move |_, _| Err(Ctl::Continue(Box::new(label.clone()))))
        }
        // a function-body `use` binds names at run time: the walker runs such functions
        Statement::Use { .. } => return None,
        Statement::Match { value, arms, .. } => super::matching::match_stmt(cx, value, arms)?.code(),
        _ => return None,
    };
    Some(code)
}

/// `let x = <method call / block>` whose value may be a reference (the walker's `eval_raw_binding`):
/// the local is boxed (reads follow references) and the declared type coerces anything but a reference.
fn raw_let(cx: &mut Cx, name: Option<&'static str>, ty: Option<&'static Type>, v: X) -> Code {
    let v = match name {
        Some(_) => v.code(),
        None => v.clean().code(), // `let _ = e` evaluates with `eval`
    };
    let slot = name.map(|n| cx.declare_boxed(n));
    cx.note_collection(slot, ty);
    Box::new(move |it, b| {
        let mut x = v(it, b)?;
        if let Some(t) = ty {
            if !matches!(x, Value::Ref(_)) {
                x = it.coerce(x, t)?;
            }
        }
        if let Some(s) = slot {
            super::fast::set(it, b + s, island::boxed(x));
        }
        Ok(Value::Unit)
    })
}

/// `let [name][: ty] = v`: a typed integer value (with an integer or no annotation) makes a typed slot.
fn let_stmt(cx: &mut Cx, name: Option<&'static str>, ty: Option<&'static Type>, v: X) -> Code {
    let width = match (&v, ty.map(IntTy::from_type)) {
        (X::I(_, u), None) => Some(*u),
        (X::I(..), Some(Some(t))) if small(t) => Some(t),
        _ => None,
    };
    if let (Some(t), X::I(..)) = (width, &v) {
        let X::I(i, u) = v else { unreachable!() };
        let slot = name.map(|n| cx.declare(n, Some(t)));
        let kind = slot_kind(cx, slot);
        return Box::new(move |it, b| {
            let mut x = i.get(it, b)?;
            if let Some(ty) = ty {
                x = typed::retype(it, x, u, t, ty)?;
            }
            match (slot, kind) {
                (Some(s), Kind::Typed) => typed::set_int(it, b + s, x, t),
                (Some(s), k) => store(it, b + s, Value::Int(x as i128, t), k),
                (None, _) => {}
            }
            Ok(Value::Unit)
        });
    }
    let v = v.code();
    let slot = name.map(|n| cx.declare(n, None));
    cx.note_collection(slot, ty);
    let kind = slot_kind(cx, slot);
    Box::new(move |it, b| {
        let mut x = v(it, b)?;
        if let Some(t) = ty {
            x = it.coerce(x, t)?;
        }
        if let Some(s) = slot {
            store(it, b + s, x, kind);
        }
        Ok(Value::Unit)
    })
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Plain,
    Typed,
    Boxed,
}

pub(super) fn slot_kind(cx: &Cx, slot: Option<usize>) -> Kind {
    match slot {
        Some(s) if cx.is_boxed(s) => Kind::Boxed,
        Some(s) if cx.slot_ty(s).is_some() => Kind::Typed,
        _ => Kind::Plain,
    }
}

/// A fresh binding of a slot (`let`, a loop variable): a boxed local gets a new walker slot, as the
/// walker's `define` does (closures that captured the previous one keep it).
#[inline(always)]
pub(super) fn store(it: &mut Interpreter, i: usize, v: Value, kind: Kind) {
    match kind {
        Kind::Boxed => super::fast::set(it, i, island::boxed(v)),
        _ => super::fast::set(it, i, v),
    }
}

/// `slot = v` / `slot op= v`; the walker evaluates the right side, marks the target, then stores.
fn assign(cx: &mut Cx, slot: usize, v: X, op: Option<CompoundOp>, tloc: Loc) -> Code {
    let bop = op.map(crate::interpreter::ops::compound_to_binary);
    let rhs = match &v {
        X::I(I::Const(k), u) => Some((*u, Some(*k))),
        X::I(_, u) => Some((*u, None)),
        _ => None,
    };
    if let Some(t) = cx.slot_ty(slot) {
        if cx.assign_ok(slot, rhs, bop) {
            let X::I(i, u) = v else { unreachable!("assign_ok accepts typed integers only") };
            return match bop {
                None => Box::new(move |it, b| {
                    let x = i.get(it, b)?;
                    it.mark(tloc);
                    typed::set_int(it, b + slot, x, t);
                    Ok(Value::Unit)
                }),
                Some(bop) => {
                    let (code, _) = typed::arith(bop, I::Slot(slot), t, i, u, tloc).expect("integer operator");
                    Box::new(move |it, b| {
                        let x = code(it, b)?;
                        typed::set_int(it, b + slot, x, t);
                        Ok(Value::Unit)
                    })
                }
            };
        }
    }
    untyped_assign(slot, v.code(), op, tloc)
}

fn untyped_assign(slot: usize, v: Code, op: Option<CompoundOp>, tloc: Loc) -> Code {
    Box::new(move |it, b| {
        let rhs = v(it, b)?;
        it.mark(tloc);
        let new = match op {
            None => retag(&it.rstack[b + slot], rhs),
            Some(cop) => {
                let bop = crate::interpreter::ops::compound_to_binary(cop);
                if let Some(r) = super::fast::compound_int(it, b, slot, bop, &rhs) {
                    return r.map(|_| Value::Unit);
                }
                let cur = std::mem::replace(&mut it.rstack[b + slot], Value::Unit);
                if let (Value::Str(_), Value::Str(add), CompoundOp::Add) = (&cur, &rhs, cop) {
                    let mut cur = cur;
                    if let Value::Str(rc) = &mut cur {
                        Rc::make_mut(rc).push_str(add);
                    }
                    it.rstack[b + slot] = cur;
                    return Ok(Value::Unit);
                }
                match it.binary(bop, cur.clone(), rhs) {
                    Ok(x) => x,
                    Err(e) => {
                        it.rstack[b + slot] = cur;
                        return Err(e);
                    }
                }
            }
        };
        super::fast::set(it, b + slot, new);
        Ok(Value::Unit)
    })
}

/// The walker's `retag`: assigning a bare literal keeps the declared width of the old value.
fn retag(old: &Value, new: Value) -> Value {
    match (old, &new) {
        (Value::Int(_, ot), Value::Int(n, IntTy::Lit)) if *ot != IntTy::Lit && ot.fits(*n) => Value::Int(*n, *ot),
        (Value::Float(_, ot), Value::Float(n, FloatTy::Lit)) => Value::Float(if *ot == FloatTy::F32 { *n as f32 as f64 } else { *n }, *ot),
        (Value::Float(_, ot), Value::Int(n, IntTy::Lit)) => Value::Float(if *ot == FloatTy::F32 { *n as f32 as f64 } else { *n as f64 }, *ot),
        _ => new,
    }
}

pub(super) fn run_all(it: &mut Interpreter, b: usize, codes: &[Code]) -> R<Vec<Value>> {
    let mut out = Vec::with_capacity(codes.len());
    for c in codes {
        out.push(c(it, b)?);
    }
    Ok(out)
}
