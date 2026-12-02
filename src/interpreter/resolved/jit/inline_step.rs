//! Forced inline of a step-loop call: stage 1 of `docs/design/interp-step-loop-unit.md`, behind the DEBUG switch
//! `WJ_JIT_INLINE_STEP` / `wj run --jit-inline-step` (default off; off, nothing here runs and no unit changes). The
//! design document is on branch `perf-interp-l23-design` (not yet merged).
//!
//! A loop such as `while step < n { advance(bodies, 0.01); step += 1 }` spends most of its time in the call: the
//! callee's own loops compile as units of their own and every call pays an entry and exit. With the switch on, the
//! call statement is lowered INTO the loop's unit: the callee's body is lowered in a frame of its own (`Lo::frames`:
//! it sees only its parameters and lets) against the callee's statement registry (`CompiledFn::unit_reg`).
//!
//! Which calls (all facts, no names): `osr::note_step_call` records a call statement in a loop whose callee is a
//! plain module function (no return value, type parameters, decorators, `self`) with name parameters and name or
//! literal arguments; the loop is then compiled on its first entry (the deferral rule: `OsrSite::prime`, so the
//! callee never runs often enough in the closures to become a unit of its own). Here, an argument binds as follows:
//! a vector, map or struct handle of the caller binds the parameter to the same slot (a parameter the callee
//! mutates is the caller's place, one it does not is a shared read; for the latter a parameter type the walker
//! would retag, `Vec<f64>` and the integer vectors, refuses); a struct local of the caller held as its fields binds
//! the same fields when the callee mutates the parameter (its place; a copied one refuses); a scalar binds a fresh variable coerced to the parameter type, as
//! the walker binds it (a scalar parameter the callee mutates refuses). Every statement of the body must lower to
//! machine code: any call (recursion included), `return` with a value and statements the closures would run refuse
//! (`run_stmt` refuses inside a frame). A `return` without a value jumps to the call's join, the end of the body
//! (`inl_return`; counter `inlreturn`). A refused inlining refuses the unit and `lower::lower` lowers it again
//! without it.
//!
//! Resumption (the soundness argument). Machine code leaves an inlined call only through an exit: an exit inside
//! the call resumes the closure engine AT THE CALL STATEMENT (its path is cut to the caller's), which runs the
//! whole call again. That is exact while the call has not changed anything the program can see: its lets and
//! scalar parameters are its own (discarded), and the caller's variables are not written by it (scalar parameters
//! are copies; handles are written only through committed stores). A flag variable `dirty` (0 at the call's start)
//! is set after every statement that can commit (anything but a `let`, an assignment to a name of the frame, or a
//! compound statement, whose own statements set it). An exit taken with `dirty` set does not resume: it raises a
//! loud internal error (`Exit::poison`), since resuming inside the callee is stage 3. A `return` creates no exit and
//! commits nothing. Mutants: `deferinl`, `inlshadow` (`osr.rs`), `inlparam`, `inlret`, `inlretfall`, `inlretval`,
//! `inldirty` (here and `lower.rs`).

use super::kinds::{Class, Ty};
use super::lower::{Bind, Exit, Lo, E, S};
use crate::interpreter::resolved::expr::vec_retag;
use crate::parser::{Expression, Statement};
use cranelift_codegen::ir::{types, Block, InstBuilder};
use cranelift_frontend::Variable;

/// Offset of an inlined callee's slots in the hoisting analysis (its frame's slots are not the loop's).
pub(super) const SLOTS: usize = 1 << 24;

/// The call being inlined.
pub(super) struct Inl {
    /// Length of the caller's statement path at the call (an exit inside resumes there).
    pub(super) path_len: usize,
    /// Nonzero once the call may have changed what the program sees.
    pub(super) dirty: Variable,
    /// `Lo::loops` at the call: `break`/`continue` inside reach only the callee's own loops.
    pub(super) loops: usize,
    /// `Lo::frames` inside the call: a `return` belongs to the call only at this depth.
    frames: usize,
    /// Where a `return` of the callee goes: the end of its body, before anything emitted after it.
    join: Block,
    /// The variable types on each `return` edge (the join reconciles them as an `if` join does).
    rets: Vec<Vec<Ty>>,
}

/// How an argument binds its parameter.
enum Arg {
    Handle(usize, Class),
    /// A struct local of the caller held as its fields, for a parameter the callee mutates (its place).
    Struct(usize),
    Scalar(E),
}

impl Lo<'_, '_> {
    /// `None`: `s` is not a recorded step call (lowered as before). `Some(None)`: it is one and could not be inlined
    /// (the unit is refused; `lower::lower` retries without inlining).
    pub(super) fn step_inline(&mut self, s: S) -> Option<Option<bool>> {
        if !self.frames.is_empty() || self.inl.is_some() || self.it.fast_off("stepinline") {
            return None;
        }
        let f = self.reg().step_callee(s)?;
        let Statement::Expression { expr: Expression::Call { arguments, .. }, .. } = s else { return None };
        let callee = self.it.compiled_for(&f).and_then(|c| c.unit_reg.as_ref().and_then(|w| w.upgrade()));
        let Some(callee) = callee else {
            return self.not_inlined(s, "the callee has no statement registry (not compiled, or no loop)");
        };
        let mutated = self.it.param_mutation(&f);
        let mut args = Vec::new();
        for (i, (p, (_, a))) in f.params.iter().zip(arguments.iter()).enumerate() {
            let m = mutated.get(i).copied().unwrap_or(false);
            let arg = match a {
                Expression::Identifier { name, .. } => match self.lookup(name) {
                    Some(Bind::Handle(slot, c @ (Class::Vec(_) | Class::Map(_) | Class::Struct(_)))) if m || vec_retag(&p.type_).is_none() => Arg::Handle(*slot, c.clone()),
                    Some(Bind::Struct(sid)) if m => Arg::Struct(*sid),
                    Some(Bind::Var(_)) if !m && !self.struct_valued(a) => Arg::Scalar(a),
                    b => {
                        let what = match b {
                            None => "not a local of the loop".to_string(),
                            Some(Bind::Handle(_, c)) => format!("a handle of class {c:?}"),
                            Some(Bind::Struct(_)) => "a struct local".to_string(),
                            Some(Bind::Var(_)) => "a scalar".to_string(),
                        };
                        return self.not_inlined(s, &format!("argument `{name}` (parameter mutated: {m}) is {what}"));
                    }
                },
                Expression::Literal { .. } if !m => Arg::Scalar(a),
                _ => return self.not_inlined(s, "an argument binds as neither a handle, a mutated struct local nor a scalar copy"),
            };
            args.push((p.name.as_str(), &p.type_, arg));
        }
        let list: &'static [S] = &f.body;
        if args.len() != f.params.len() || !list.iter().all(|s| callee.code(s).is_some() && crate::interpreter::resolved::osr::loc(s).is_some()) {
            return self.not_inlined(s, "a callee statement the closure engine cannot resume at");
        }
        if self.it.mutant("inlparam") && args.len() >= 2 {
            let (l, r) = args.split_at_mut(1);
            std::mem::swap(&mut l[0].2, &mut r[0].2); // binds the first two parameters crosswise
        }
        // code is emitted from here: a failure refuses the unit (`stmt_in` must not run the call in the closures)
        self.inl_failed = true;
        let caller_vars = self.vars.len();
        let mut bound = Vec::new();
        for (name, ty, arg) in args {
            let b = match arg {
                Arg::Handle(slot, c) => Bind::Handle(slot, c),
                Arg::Struct(sid) => Bind::Struct(sid),
                Arg::Scalar(a) => {
                    let Some(x) = self.coerce_param(a, ty) else { return Some(None) };
                    let id = self.new_var(super::lower::NO_SLOT, x.ty, true);
                    self.def(id, x.v);
                    Bind::Var(id)
                }
            };
            bound.push((name, b));
        }
        let dirty = self.b.declare_var(types::I64);
        let zero = self.b.ins().iconst(types::I64, 0);
        self.b.def_var(dirty, zero);
        let base = self.scope_count();
        self.frames.push(base);
        self.push_scope();
        for (n, b) in bound {
            self.bind(n, b);
        }
        let saved = self.inl_reg.replace(callee);
        let join = self.b.create_block();
        self.inl = Some(Inl { path_len: self.path.len(), dirty, loops: self.loops.len(), frames: self.frames.len(), join, rets: Vec::new() });
        let r = self.statements(list);
        let rets = self.inl.take().map(|i| i.rets).unwrap_or_default();
        self.inl_reg = saved;
        while self.scope_count() > base {
            self.pop_scope();
        }
        self.frames.pop();
        // the join of the callee's `return`s and the end of its body: the caller's variables must arrive with one
        // type on every edge (the `if` join rule); the callee's own are dead here
        let r = r.and_then(|ended| match rets.first() {
            None => Some(ended),
            Some(first) => {
                let tys = first[..caller_vars].to_vec();
                if !ended {
                    self.b.ins().jump(join, &[]);
                }
                let same = rets.iter().all(|t| t[..caller_vars] == tys[..]) && (ended || self.tys()[..caller_vars] == tys[..]);
                if !same {
                    self.refused(|| "a local's width differs between a `return` of the inlined call and its end".into());
                    return None;
                }
                self.set_tys(&tys);
                self.b.switch_to_block(join);
                self.b.seal_block(join);
                self.retinl = true;
                Some(false)
            }
        });
        let Some(ended) = r else {
            if self.it.jit_debug {
                eprintln!("[jit] step call at {}: not inlined: {}", at(s), self.why.as_deref().unwrap_or("a callee statement is outside the subset"));
            }
            self.inl_failed = true; // a statement inside may have consumed the flag: the call must not run in the closures
            return Some(None);
        };
        self.inl_failed = false;
        self.stepinl = true;
        Some(Some(ended))
    }

    /// A `return` inside an inlined call (`native`): without a value, a jump to the call's join; the call ends there
    /// as at the end of its body (a return evaluates and commits nothing, and an inlined callee has no `defer`).
    /// `None` refuses the inline (the unit is lowered again with the call native).
    pub(super) fn inl_return(&mut self, s: S) -> Option<bool> {
        let Statement::Return { value, .. } = s else { return None };
        let frames = self.frames.len();
        let inl = self.inl.as_ref()?;
        if inl.frames != frames {
            return None; // not the step call's own statement (expression inlines lower no statements: unreachable)
        }
        if value.is_some() && !self.it.mutant("inlretval") {
            // the walker evaluates the value (it can trap there): the native call keeps that exact
            self.refused(|| "a `return` with a value inside an inlined call".into());
            return None;
        }
        if self.it.fast_off("inlreturn") {
            self.refused(|| "a `return` inside an inlined call (nofast-inlreturn)".into());
            return None;
        }
        if self.it.mutant("inlret") {
            self.exit_now(true); // the return as the unit's exit: it resumes at the call, which runs again
            return Some(true);
        }
        if self.it.mutant("inlretfall") {
            return Some(false); // the return goes on with the callee's next statement
        }
        let tys = self.tys();
        let inl = self.inl.as_mut()?;
        inl.rets.push(tys);
        let join = inl.join;
        self.b.ins().jump(join, &[]);
        Some(true)
    }

    /// The step call `s` is lowered as before (`WJ_JIT_DEBUG` says why).
    fn not_inlined(&mut self, s: S, why: &str) -> Option<Option<bool>> {
        if self.it.jit_debug {
            eprintln!("[jit] step call at {}: not inlined: {why}", at(s));
        }
        None
    }

    /// After statement `s` of an inlined call: set `dirty` unless `s` cannot have changed what the program sees.
    pub(super) fn note_commit(&mut self, s: S) {
        let Some(dirty) = self.inl.as_ref().map(|i| i.dirty) else { return };
        let own = match s {
            // compound statements: their own statements set the flag
            Statement::Let { .. } | Statement::If { .. } | Statement::While { .. } | Statement::For { .. } => true,
            Statement::Break { .. } | Statement::Continue { .. } => true,
            Statement::Assignment { target: Expression::Identifier { name, .. }, .. } => matches!(self.lookup(name), Some(Bind::Var(_))),
            _ => false,
        };
        if !own {
            let one = self.b.ins().iconst(types::I64, 1);
            self.b.def_var(dirty, one);
        }
    }

    /// At the start of exit `id`'s body (an exit inside an inlined call): when the call has changed state, leave
    /// through a poisoned exit instead (the run fails loudly; `osr::execute`).
    pub(super) fn poison_if(&mut self, id: usize, dirty: Variable) {
        let mut path = self.exits[id].path.clone();
        if let Some(l) = path.last_mut() {
            l.idx += 1;
        }
        self.exits.push(Exit { path, spills: Vec::new(), planned: true, after: true, structs: Vec::new(), poison: true });
        let pid = self.exits.len() - 1;
        let d = self.b.use_var(dirty);
        let (bad, ok) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(d, bad, &[], ok, &[]);
        self.b.switch_to_block(bad);
        self.b.seal_block(bad);
        let r = self.b.ins().iconst(types::I64, pid as i64);
        self.b.ins().return_(&[r]);
        self.b.switch_to_block(ok);
        self.b.seal_block(ok);
    }
}

fn at(s: S) -> String {
    crate::interpreter::resolved::osr::loc(s).map(|l| format!("{}:{}", l.file.display(), l.line)).unwrap_or_default()
}
