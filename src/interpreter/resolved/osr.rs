//! What a loop needs to leave the closure engine and come back (ADR-0020 round 3): the registry a
//! compilation pass fills for every statement inside a loop, and the per-loop `OsrSite`.
//!
//! A hot `while` loop runs as machine code (`jit/osr.rs`). Machine code only takes the happy path:
//! on anything else (an overflow, a bounds failure, a type it did not expect, `break`, `return`)
//! it writes its variables back to their slots and names the statement it stopped at. The closure
//! engine then runs that statement and the rest of the iteration with the statement codes recorded
//! here, which are the very closures the loop body is made of, so the walker's semantics, panics
//! and locations are produced by the code that always produces them.

use super::Code;
use crate::interpreter::engine::Interpreter;
use crate::interpreter::error::R;
use crate::interpreter::int::IntTy;
use crate::interpreter::value::Value;
use crate::interpreter::engine::FuncDef;
use crate::parser::{Expression, Pattern, Statement};
use crate::source_map::Location;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

/// A statement's compiled code, shared by its block and the registry.
pub(crate) type SCode = Rc<dyn Fn(&mut Interpreter, usize) -> R>;
type S = &'static Statement<'static>;

pub(crate) fn share(c: Code) -> SCode {
    Rc::from(c)
}

/// How a slot holds its value (see `compile.rs`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum SlotKind {
    Plain,
    /// Always an integer of this width.
    Typed(IntTy),
    /// A walker slot (`island::boxed`).
    Boxed,
}

/// What `scoped` does when a block ends: poison the guards of `poison` on a panic, clear `clear`.
pub(crate) struct BlockInfo {
    pub(crate) poison: Vec<usize>,
    pub(crate) clear: Vec<usize>,
}

/// A `for` loop's variable slot and the scope that holds it (released after every iteration).
pub(crate) struct ForInfo {
    pub(crate) slot: Option<usize>,
    pub(crate) scope: BlockInfo,
}

/// Statement codes, block scopes and `let` slots of the statements inside loops of one compiled
/// function (or closure body), keyed by AST address.
#[derive(Default)]
pub(crate) struct Reg {
    stmts: RefCell<HashMap<usize, SCode>>,
    blocks: RefCell<HashMap<usize, Rc<BlockInfo>>>,
    lets: RefCell<HashMap<usize, usize>>,
    fors: RefCell<HashMap<usize, Rc<ForInfo>>>,
    kinds: RefCell<Vec<SlotKind>>,
    /// The function unit's site, when the function can run as one (`compile.rs`): the loops of the function look
    /// there to hand their hotness to the whole body (`OsrSite::defer_to_body`).
    body_site: RefCell<std::rc::Weak<OsrSite>>,
    /// `WJ_JIT_INLINE_STEP`: recorded calls of module functions, keyed by the call expression (`expr.rs::call`).
    calls: RefCell<HashMap<usize, Rc<CallReg>>>,
    /// `WJ_JIT_INLINE_STEP`: call statements inside loops and the module function each one calls (`note_step_call`).
    steps: RefCell<HashMap<usize, Rc<FuncDef>>>,
}

/// A recorded call of a module function whose result is not a small integer: the closure engine's own call site
/// (`expr.rs::Site`, shared) and its location. Machine code that calls the function runs this site
/// (`jit/rt.rs::call_unit`), so which function is called, the argument codes and their order are the closure
/// engine's by construction; nothing is looked up by name.
pub(crate) struct CallReg {
    pub(crate) site: Rc<super::expr::Site>,
    pub(crate) loc: Option<&'static Location>,
}

fn key<T: ?Sized>(p: &T) -> usize {
    p as *const T as *const u8 as usize
}

impl Reg {
    pub(crate) fn set_body_site(&self, site: &Rc<OsrSite>) {
        *self.body_site.borrow_mut() = Rc::downgrade(site);
    }
    pub(crate) fn record_stmt(&self, s: S, c: &SCode) {
        self.stmts.borrow_mut().insert(key(s), c.clone());
    }
    pub(crate) fn record_block(&self, list: &'static [S], info: BlockInfo) {
        self.blocks.borrow_mut().insert(list.as_ptr() as usize, Rc::new(info));
    }
    pub(crate) fn record_for(&self, s: S, slot: Option<usize>, scope: BlockInfo) {
        self.fors.borrow_mut().insert(key(s), Rc::new(ForInfo { slot, scope }));
    }
    pub(crate) fn for_info(&self, s: S) -> Option<Rc<ForInfo>> {
        self.fors.borrow().get(&key(s)).cloned()
    }
    pub(crate) fn record_let(&self, s: S, slot: usize) {
        self.lets.borrow_mut().insert(key(s), slot);
    }
    /// The final slot kinds of the pass (set once the pass is done).
    pub(crate) fn finish(&self, slot_ty: &[Option<IntTy>], boxed: &HashSet<usize>) {
        *self.kinds.borrow_mut() = slot_ty
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                _ if boxed.contains(&i) => SlotKind::Boxed,
                Some(t) => SlotKind::Typed(*t),
                None => SlotKind::Plain,
            })
            .collect();
    }
    pub(crate) fn code(&self, s: S) -> Option<SCode> {
        self.stmts.borrow().get(&key(s)).cloned()
    }
    pub(crate) fn block(&self, list: &'static [S]) -> Option<Rc<BlockInfo>> {
        self.blocks.borrow().get(&(list.as_ptr() as usize)).cloned()
    }
    pub(crate) fn let_slot(&self, s: S) -> Option<usize> {
        self.lets.borrow().get(&key(s)).copied()
    }
    pub(crate) fn kind(&self, slot: usize) -> Option<SlotKind> {
        self.kinds.borrow().get(slot).copied()
    }
    pub(crate) fn record_call(&self, e: &'static Expression<'static>, c: CallReg) {
        self.calls.borrow_mut().insert(key(e), Rc::new(c));
    }
    /// The registered call site of call expression `e` (`expr.rs::call`; `None`: not a module function's call).
    pub(crate) fn call(&self, e: &'static Expression<'static>) -> Option<Rc<CallReg>> {
        self.calls.borrow().get(&key(e)).cloned()
    }
    /// The function a call statement inside a loop calls, when machine code may inline it (`note_step_call`).
    pub(crate) fn step_callee(&self, s: S) -> Option<Rc<FuncDef>> {
        self.steps.borrow().get(&key(s)).cloned()
    }
    pub(crate) fn has_step_call(&self, list: &[S]) -> bool {
        let steps = self.steps.borrow();
        list.iter().any(|s| steps.contains_key(&key(*s)))
    }
}

/// `WJ_JIT_INLINE_STEP` (a debug switch, default off; stage 1 of docs/design/interp-step-loop-unit.md): record a call
/// statement `f(a, b)` inside a loop whose callee machine code may inline (`jit/inline_step.rs`). Decided from facts
/// only, right after the statement is compiled: `f` is the module function the closure compiler resolved for this
/// call (its registered site, `Reg::call`: a local of that name in scope makes it a call of the local, which is never
/// registered; mutant `inlshadow` looks the name up in the module instead), the callee is a plain function without
/// a return value, type parameters, decorators or `self`, every parameter is a name, and no argument is labelled.
/// How each argument binds and what the body does are decided when it is lowered: an argument must bind as the walker
/// binds it, and every statement must be machine code (a `return`, a call, recursion included, or a closure-run
/// statement refuses the inlining, `inline_step.rs`).
pub(super) fn note_step_call(cx: &super::compile::Cx, s: S) {
    let Statement::Expression { expr: e @ Expression::Call { function: Expression::Identifier { name, .. }, arguments, .. }, .. } = s else { return };
    if arguments.iter().any(|(l, _)| l.is_some()) {
        return;
    }
    let f = match cx.reg.call(e) {
        Some(c) => c.site.f.clone(),
        None if cx.it.mutant("inlshadow") => match cx.it.modules[cx.module].funcs.get(name.as_str()) {
            Some(f) => f.clone(),
            None => return,
        },
        None => return,
    };
    let plain = f.ret.is_none() && f.type_params.is_empty() && f.decorators.is_empty() && !f.is_async && !f.is_extern && f.self_ty.is_none();
    let params = f.params.len() == arguments.len() && f.params.iter().all(|p| p.name != "self" && matches!(p.pattern, None | Some(Pattern::Identifier(_))));
    if plain && params {
        cx.reg.steps.borrow_mut().insert(key(s), f);
    }
}

/// One `while` loop of compiled code: the locals visible at it, its hotness and its machine code.
pub(crate) struct OsrSite {
    pub(crate) stmt: S,
    /// A function unit's site: the function body (`stmt` is its first statement, `names` its parameters).
    pub(crate) body: Option<&'static [S]>,
    /// Locals visible at the loop, in declaration order (a later entry shadows an earlier one).
    pub(crate) names: Vec<(&'static str, usize)>,
    /// The function's registry (owned by `Interpreter::osr_regs`; the codes in it own this site).
    pub(crate) reg: Weak<Reg>,
    hits: Cell<u32>,
    /// Never worth trying again (the loop is outside the machine-code subset).
    pub(crate) dead: Cell<bool>,
    /// A loop that already handed its hotness to its function's unit once (it is compiled as a loop the next time).
    deferred: Cell<bool>,
    #[cfg(feature = "jit")]
    pub(crate) units: RefCell<super::jit::osr::Units>,
}

impl OsrSite {
    pub(crate) fn new(stmt: S, names: Vec<(&'static str, usize)>, reg: Weak<Reg>) -> OsrSite {
        OsrSite {
            stmt,
            body: None,
            names,
            reg,
            hits: Cell::new(0),
            dead: Cell::new(false),
            deferred: Cell::new(false),
            #[cfg(feature = "jit")]
            units: RefCell::new(Default::default()),
        }
    }

    /// The site of a function body (`jit/osr.rs::enter_body`): armed after `jit_loop_hot` calls.
    pub(crate) fn body(body: &'static [S], params: Vec<(&'static str, usize)>, reg: Weak<Reg>) -> OsrSite {
        OsrSite { body: Some(body), ..OsrSite::new(body[0], params, reg) }
    }

    /// Try machine code at the next head (`WJ_JIT_INLINE_STEP`: a loop with a call to inline is compiled first, before
    /// the callee's own loops get hot; mutant `deferinl` leaves the loop to get hot as any other).
    pub(crate) fn prime(&self, it: &Interpreter) {
        if !it.mutant("deferinl") {
            self.hits.set(it.jit_loop_hot);
        }
    }

    /// One more iteration ran in the closure engine.
    #[inline(always)]
    pub(crate) fn tick(&self) {
        self.hits.set(self.hits.get().saturating_add(1));
    }

    /// Wait another `jit_loop_hot` iterations before trying again.
    pub(crate) fn cool(&self) {
        self.hits.set(0);
    }

    /// Should the loop head try machine code now?
    #[inline(always)]
    pub(crate) fn armed(&self, it: &Interpreter) -> bool {
        !self.dead.get() && self.hits.get() >= it.jit_loop_hot && it.jit_enabled && it.hot.is_none()
    }

    /// A loop of a function that can run as one unit, in a function that has been called at least `DEFER_CALLS` times
    /// without the loop reaching its hotness sooner (few iterations per call): compile the whole body instead of this
    /// loop. The function's site is armed (its next call enters machine code) and this loop waits another
    /// `jit_loop_hot` iterations. Only before the loop has a unit of its own. Once per loop: if the body's unit is refused, the loop is compiled as before, at
    /// most `jit_loop_hot` iterations later. Only the time of compilation changes: a unit's result does not depend on
    /// when it was compiled (`WJ_JIT_LOOP_HOT=0` enters every unit at its first chance).
    #[inline(never)]
    pub(crate) fn defer_to_body(&self, it: &Interpreter) -> bool {
        const DEFER_CALLS: u32 = 3;
        if self.deferred.get() || self.body.is_some() || it.fast_off("loopdefer") {
            return false;
        }
        // a loop that already has a unit (it ran hot in an earlier call) keeps it: entering it is cheaper than compiling the body
        if self.has_unit() && !it.mutant("deferunit") {
            return false;
        }
        let Some(reg) = self.reg.upgrade() else { return false };
        let Some(body) = reg.body_site.borrow().upgrade() else { return false };
        let calls = body.hits.get();
        let calls_ok = calls >= DEFER_CALLS || it.mutant("deferearly");
        if body.dead.get() || !calls_ok || calls >= it.jit_loop_hot {
            return false;
        }
        body.hits.set(it.jit_loop_hot);
        if !it.mutant("deferagain") {
            self.deferred.set(true);
        }
        self.cool();
        true
    }

    /// Has this loop compiled a unit of its own? Never without the `jit` feature: there is no machine code to hold.
    #[cfg(feature = "jit")]
    fn has_unit(&self) -> bool {
        self.units.borrow().any()
    }

    #[cfg(not(feature = "jit"))]
    fn has_unit(&self) -> bool {
        false
    }

    /// The slot a name in the loop refers to, if it is a local visible at the loop.
    pub(crate) fn slot_of(&self, name: &str) -> Option<usize> {
        self.names.iter().rev().find(|(n, _)| *n == name).map(|(_, s)| *s)
    }
}

/// A loop head that never enters machine code (`--no-default-features`): run the closures.
#[cfg(not(feature = "jit"))]
pub(crate) fn enter(_: &mut Interpreter, _: usize, _: &OsrSite) -> R<bool> {
    Ok(false)
}

#[cfg(not(feature = "jit"))]
pub(crate) fn enter_for(_: &mut Interpreter, _: usize, _: &OsrSite, _: i128, _: i128, _: IntTy) -> R<Option<i128>> {
    Ok(None)
}

#[cfg(not(feature = "jit"))]
pub(crate) fn enter_body(_: &mut Interpreter, _: usize, _: &OsrSite) -> R<bool> {
    Ok(false)
}

#[cfg(feature = "jit")]
pub(crate) use super::jit::osr::{enter, enter_body, enter_for};

/// Release the locals of a finished block as `scoped` does (`compile.rs`).
pub(crate) fn close_block<T>(it: &mut Interpreter, b: usize, info: Option<&BlockInfo>, r: R<T>) -> R<T> {
    let Some(info) = info else { return r };
    if info.clear.is_empty() {
        return r;
    }
    if matches!(&r, Err(crate::interpreter::error::Ctl::Err(e)) if e.kind == crate::interpreter::error::ErrorKind::Panic) {
        for s in &info.poison {
            if let Value::Ref(p) = &it.rstack[b + s] {
                crate::interpreter::scope::poison_if_guard(&p.slot.borrow());
            }
        }
    }
    for s in &info.clear {
        super::fast::set(it, b + s, Value::Unit);
    }
    r
}

/// The location the closure engine marks before running statement `s`.
pub(crate) fn loc(s: S) -> Option<&'static Location> {
    crate::interpreter::eval_expr::stmt_loc(s)
}
