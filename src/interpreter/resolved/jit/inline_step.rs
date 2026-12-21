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
//! plain module function (no return value, type parameters, decorators, `self`) with name parameters and unlabelled
//! arguments; the loop is then compiled on its first entry (the deferral rule: `OsrSite::prime`, so the callee never
//! runs often enough in the closures to become a unit of its own). Here, an argument binds as the walker binds it
//! (`call.rs::eval_args`, `place::arg`): a vector, map or struct handle of the caller binds the parameter to the same
//! slot (a parameter the callee mutates is the caller's place, one it does not is a shared read; for the latter a
//! parameter type the walker would retag, `Vec<f64>` and the integer vectors, refuses); a struct local of the caller
//! held as its fields binds the same fields when the callee mutates the parameter (its place; a copied one refuses);
//! a scalar local passed to a parameter the callee mutates is a place too: a frame variable starts as its value and
//! type (the walker's reference is not coerced) and the caller's variable receives the parameter's last value after
//! the callee's last statement (copy-in, copy-out; one local passed to two such parameters refuses); any other
//! argument (a literal, a name, an expression) is a value: it is evaluated in the caller's frame before the callee's
//! is pushed and binds a fresh variable coerced to the parameter type, which the callee may write. A field or index
//! place passed to a mutated parameter and a struct value refuse. Expressions machine code lowers only read, so
//! evaluating an argument commits nothing. Every statement of the body must lower to machine code: any call
//! (recursion included), `return` with a value and statements the closures would run refuse (`run_stmt` refuses
//! inside a frame). A `return` without a value jumps to the call's join, the end of the body, before the copy-out
//! (`inl_return`; counter `inlreturn`). A refused inlining refuses the unit and `lower::lower` lowers it again
//! without it.
//!
//! Resumption (the soundness argument). Machine code leaves an inlined call only through an exit: an exit inside
//! the call resumes the closure engine AT THE CALL STATEMENT (its path is cut to the caller's), which runs the
//! whole call again. That is exact while the call has not changed anything the program can see: its lets and
//! scalar parameters are its own (discarded), and the caller's variables are not written by it before its end
//! (scalar parameters are frame variables, a place argument is written only by the copy-out after the last
//! statement; handles are written only through committed stores). A flag variable `dirty` (0 at the call's start)
//! is set after every statement that can commit (anything but a `let`, an assignment to a name of the frame, or a
//! compound statement, whose own statements set it). An exit taken with `dirty` set does not resume: it raises a
//! loud internal error (`Exit::poison`), since resuming inside the callee is stage 3. A `return` creates no exit and
//! commits nothing. Mutants: `deferinl`, `inlshadow` (`osr.rs`), `inlparam`, `inlret`, `inlretfall`, `inlretval`,
//! `inldirty` (here and `lower.rs`); for the argument bindings `inlargscope`, `inlparamalias`, `inlnocopyout`,
//! `inlfieldplace`. Counters `inlargexpr`, `inlmutparam`, `inlreturn`.

use super::kinds::{Class, Ty};
use super::lower::{Bind, Exit, Lo, ParamCell, ParamEntry, ParamKind, Val, E, S};
use crate::interpreter::engine::Interpreter;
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
    /// The parameter table: how each parameter is rebuilt in the callee's frame (`CalleeExit::params`).
    pub(super) params: Vec<super::lower::ParamEntry>,
    /// The callee's declared parameter names, in order: what the oracle for the table is built from.
    pub(super) names: Vec<&'static str>,
}

/// How an argument binds its parameter.
enum Arg {
    Handle(usize, Class),
    /// A struct local of the caller held as its fields, for a parameter the callee mutates (its place).
    Struct(usize),
    /// A value the walker passes by value, coerced to the parameter type; `true`: an expression other than a name or
    /// a literal, evaluated in the caller's frame.
    Scalar(E, bool),
    /// A scalar local of the caller passed to a parameter the callee mutates: the walker passes its place
    /// (`place::arg`, not coerced). Copied in, copied out after the callee's last statement.
    Place(usize),
}

impl Lo<'_, '_> {
    /// The table's cell for the scalar frame variable `id` of type `ty`. Mutants: `inlwidth` rebuilds an integer as
    /// `i64`, `inlf32as64` an `f32` as `f64`.
    fn param_cell(&self, id: usize, ty: Ty) -> ParamCell {
        let rebuilt = match ty {
            Ty::Int(_) if self.it.mutant("inlwidth") => Ty::Int(crate::interpreter::int::IntTy::I64),
            Ty::Flt(crate::interpreter::value::FloatTy::F32) if self.it.mutant("inlf32as64") => Ty::Flt(crate::interpreter::value::FloatTy::F64),
            t => t,
        };
        ParamCell { buf: id, ty: rebuilt }
    }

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
        let (mut argexpr, mut mutparam) = (false, false);
        for (i, (p, (_, a))) in f.params.iter().zip(arguments.iter()).enumerate() {
            let m = mutated.get(i).copied().unwrap_or(false);
            // `edit place` lends the place, as the registered call binds it (`expr.rs::call`)
            let a: &'static Expression<'static> = Interpreter::edit_arg(*a);
            let arg = match a {
                Expression::Identifier { name, .. } => match self.lookup(name) {
                    Some(Bind::Handle(slot, c @ (Class::Vec(_) | Class::Map(_) | Class::Struct(_)))) if m || vec_retag(&p.type_).is_none() => Arg::Handle(*slot, c.clone()),
                    Some(Bind::Struct(sid)) if m => Arg::Struct(*sid),
                    Some(Bind::Var(_)) if !m && !self.struct_valued(a) => Arg::Scalar(a, false),
                    Some(Bind::Var(id)) if m && !self.it.fast_off("inlmutparam") => Arg::Place(*id),
                    Some(Bind::Var(_)) if m => return self.not_inlined(s, "a mutated scalar parameter (nofast-inlmutparam)"),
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
                // a field or index place of a mutated parameter: the walker passes the place and the callee's writes
                // reach it (a store to a handle, not modeled here; mutant `inlfieldplace` binds a copy)
                _ if m && Interpreter::is_place_expr(a) && !self.it.mutant("inlfieldplace") => {
                    return self.not_inlined(s, &format!("argument {} is a field or index place of a parameter the callee mutates", i + 1));
                }
                _ if self.struct_valued(a) => return self.not_inlined(s, &format!("argument {} is a struct value (a copy)", i + 1)),
                _ if m && self.it.fast_off("inlmutparam") => return self.not_inlined(s, "a mutated scalar parameter (nofast-inlmutparam)"),
                Expression::Literal { .. } => Arg::Scalar(a, false),
                _ if self.it.fast_off("inlargexpr") => return self.not_inlined(s, "an expression argument (nofast-inlargexpr)"),
                _ => Arg::Scalar(a, true),
            };
            argexpr |= matches!(arg, Arg::Scalar(_, true));
            mutparam |= m && matches!(arg, Arg::Scalar(..) | Arg::Place(_));
            args.push((p.name.as_str(), &p.type_, arg));
        }
        // two references to one local: a copy each would lose a write. `wj check` refuses such a call (WJ0219), so this
        // is a second line, not reachable from a checked program
        let places: Vec<usize> = args.iter().filter_map(|(_, _, a)| if let Arg::Place(id) = a { Some(*id) } else { None }).collect();
        if places.iter().enumerate().any(|(k, id)| places[..k].contains(id)) {
            return self.not_inlined(s, "one local is passed to two parameters the callee mutates");
        }
        let list: &'static [S] = f.body;
        if args.len() != f.params.len() || !list.iter().all(|s| callee.code(s).is_some() && crate::interpreter::resolved::osr::loc(s).is_some()) {
            return self.not_inlined(s, "a callee statement the closure engine cannot resume at");
        }
        if self.it.mutant("inlparam") && args.len() >= 2 {
            let (l, r) = args.split_at_mut(1);
            std::mem::swap(&mut l[0].2, &mut r[0].2); // binds the first two parameters crosswise
        }
        // code is emitted from here: a failure refuses the unit (`stmt_in` must not run the call in the closures)
        self.inl_failed = true;
        // every argument is evaluated in the caller's frame, before the callee's is pushed (mutant `inlargscope`
        // evaluates expression arguments inside the callee's frame, after the other parameters are bound)
        let late_scope = self.it.mutant("inlargscope");
        let caller_vars = self.vars.len();
        // every variable from here to the call's end is the callee's: its definitions get shadow stores (`shadow.rs`)
        self.callee_first = Some(caller_vars);
        let mut bound = Vec::new();
        let mut late = Vec::new();
        let mut outs = Vec::new();
        let mut table: Vec<ParamEntry> = Vec::new();
        for (k, (name, ty, arg)) in args.into_iter().enumerate() {
            let m = mutated.get(k).copied().unwrap_or(false);
            let b = match arg {
                Arg::Handle(slot, c) => {
                    let kind = if m { ParamKind::MutHandle } else { ParamKind::ReadHandle };
                    table.push(ParamEntry { name, kind, cells: Vec::new() });
                    Bind::Handle(slot, c)
                }
                Arg::Struct(sid) => {
                    let mut cells: Vec<ParamCell> = self.struct_spill(sid).fields.iter().map(|(_, b, t)| ParamCell { buf: *b, ty: *t }).collect();
                    if self.it.mutant("inlstructfield") && cells.len() >= 2 {
                        let (a, b) = (cells[0].buf, cells[1].buf);
                        cells[0].buf = b;
                        cells[1].buf = a;
                    }
                    // mutant `inlfieldcell`: the table leaves out the struct's last field
                    if self.it.mutant("inlfieldcell") {
                        cells.pop();
                    }
                    table.push(ParamEntry { name, kind: ParamKind::MutStruct, cells });
                    Bind::Struct(sid)
                }
                Arg::Scalar(a, true) if late_scope => {
                    late.push((name, ty, a));
                    continue;
                }
                Arg::Scalar(a, _) => {
                    let Some(x) = self.coerce_param(a, ty) else {
                        self.callee_first = None;
                        return Some(None);
                    };
                    let id = self.new_var(super::lower::NO_SLOT, x.ty, true);
                    self.def(id, x.v);
                    // mutant `inlentry`: the table has no entry for the first scalar passed by value
                    if !(self.it.mutant("inlentry") && table.iter().all(|e| e.kind != ParamKind::ByValue)) {
                        table.push(ParamEntry { name, kind: ParamKind::ByValue, cells: vec![self.param_cell(id, x.ty)] });
                    }
                    Bind::Var(id)
                }
                // mutant `inlparamalias`: the parameter is the caller's variable itself (an exit inside the callee
                // then resumes at the call with the caller's variable already written)
                Arg::Place(id) if self.it.mutant("inlparamalias") => Bind::Var(id),
                Arg::Place(id) => {
                    // the walker's reference is not coerced: the frame variable starts as the caller's value and type
                    let (v, ty) = (self.b.use_var(self.vars[id].var), self.vars[id].ty);
                    let p = self.new_var(super::lower::NO_SLOT, ty, true);
                    self.def(p, v);
                    outs.push((id, p));
                    // mutant `inlplacecell`: the table's cell is the caller's variable, not the callee's copy
                    let cell = if self.it.mutant("inlplacecell") { self.param_cell(id, ty) } else { self.param_cell(p, ty) };
                    table.push(ParamEntry { name, kind: ParamKind::Place, cells: vec![cell] });
                    Bind::Var(p)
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
        let late_ok = late.into_iter().all(|(n, ty, a)| match self.coerce_param(a, ty) {
            Some(x) => {
                let id = self.new_var(super::lower::NO_SLOT, x.ty, true);
                self.def(id, x.v);
                self.bind(n, Bind::Var(id));
                true
            }
            None => false,
        });
        let saved = self.inl_reg.replace(callee);
        let join = self.b.create_block();
        self.inl = Some(Inl { path_len: self.path.len(), dirty, loops: self.loops.len(), frames: self.frames.len(), join, rets: Vec::new(), params: table, names: f.params.iter().map(|p| p.name.as_str()).collect() });
        let r = if late_ok { self.statements(list) } else { None };
        let rets = self.inl.take().map(|i| i.rets).unwrap_or_default();
        self.inl_reg = saved;
        while self.scope_count() > base {
            self.pop_scope();
        }
        self.frames.pop();
        self.callee_first = None;
        // the join of the callee's `return`s and the end of its body: the caller's variables and the frame variables
        // of place arguments (the copy-out below reads them) must arrive with one type on every edge (the `if` join
        // rule); the callee's others are dead here
        let live: Vec<usize> = (0..caller_vars).chain(outs.iter().map(|&(_, p)| p)).collect();
        let pick = |t: &[Ty]| live.iter().map(|&k| t[k]).collect::<Vec<Ty>>();
        let r = r.and_then(|ended| match rets.first() {
            None => Some(ended),
            Some(first) => {
                let tys = pick(first);
                if !ended {
                    self.b.ins().jump(join, &[]);
                }
                let same = rets.iter().all(|t| pick(t) == tys) && (ended || pick(&self.tys()) == tys);
                if !same {
                    self.refused(|| "a local's width differs between a `return` of the inlined call and its end".into());
                    return None;
                }
                for (&k, &t) in live.iter().zip(&tys) {
                    self.vars[k].ty = t;
                }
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
        // the end of the call: each place argument receives its parameter's last value, as the walker's writes
        // through the reference left it (mutant `inlnocopyout` drops this)
        if !ended && !self.it.mutant("inlnocopyout") {
            for (id, p) in outs {
                let v = Val::of(self.b.use_var(self.vars[p].var), self.vars[p].ty);
                if self.set_var(id, v).is_none() {
                    return Some(None); // `inl_failed` is still set: the unit is lowered again without inlining
                }
            }
        }
        self.inl_failed = false;
        self.stepinl = true;
        self.argexpr |= argexpr;
        self.mutparam |= mutparam;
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
        self.exits.push(Exit { path, spills: Vec::new(), planned: true, after: true, structs: Vec::new(), poison: true, callee: None });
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
