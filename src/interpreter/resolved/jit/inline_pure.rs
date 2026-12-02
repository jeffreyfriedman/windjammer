//! Pure-helper inline (stage S1 of `docs/design/interp-inline-callee.md`), behind the DEBUG switch
//! `WJ_JIT_INLINE_STEP` / `wj run --jit-inline-step` (default off; off, nothing here runs and no unit changes).
//! Soundness: `docs/design/interp-soundness/inline-step.md`, section "Pure helpers (S1)".
//!
//! A call of a module function in expression position (`s += get(v, i)`) is lowered into the unit as its value: the
//! callee's `let`s and tail expression, in a frame of its own (`Lo::frames`), exactly as `lower_struct::inline_call`
//! inlines a pure method. Which function: the one the closure compiler resolved for this call (`Reg::call`, registered
//! with the switch on); a local of that name in scope makes it a call of the local, which is never registered.
//! Facts only, no names. The callee must be pure by construction: its body is `let`s and a tail that machine code
//! lowers (no statement that stores, no loop, no call other than another registered pure one), it mutates no
//! parameter (`param_mutation`), it has a declared scalar return type, no type parameters, decorators, `self`,
//! `async` or `extern`, and every parameter is a plain name.
//!
//! Binding, as the walker binds: a scalar argument is any expression machine code lowers, coerced to the parameter
//! type (`coerce_param`); a struct local passed by value binds a copy of its fields; a vector, map or struct handle
//! of the caller binds the parameter to the caller's own slot (a shared read: the callee mutates no parameter). A
//! vector is the one handle the walker may change at the call: it retags or rebuilds the vector when its FIRST
//! element is an untyped literal (`expr.rs::retag_arg`, `coerce.rs::needs_coerce`), so every call checks that it is
//! not (`rt::vec_bind_ok`); otherwise the unit leaves at the caller statement and the closure engine makes the call.
//!
//! Exits. The callee has no statement that stores, so at any exit inside it nothing the program sees has changed
//! since the caller statement began: the exit resumes AT THE CALLER STATEMENT (the statement path is the caller's),
//! which the closure engine runs again with the real call, as for an inlined method (interp-soundness/p3.md). The
//! depth check the call stands for is the unit-entry stack check that `inline_call` already uses (`osr::execute`).
//! Counter `inlinepure` (units with at least one pure inline); `nofast-inlinepure` (debug builds) leaves the call to
//! the closures. Test-only mutants: `pureshadow` (callee found by name in the module), `puremut` (a mutated
//! parameter is not refused), `pureguard` (no first-element check on a vector argument).

use super::kinds::Class;
use super::lower::{Bind, Lo, Val, E};
use super::lower_struct::Out;
use super::rt;
use crate::interpreter::engine::FuncDef;
use crate::parser::{Expression, Pattern, Type};
use std::rc::Rc;

/// How an argument binds its parameter.
enum Arg {
    Scalar(Val),
    Struct(super::lower_struct::VVal),
    Handle(usize, Class),
}

impl Lo<'_, '_> {
    /// `f(args)` in expression position, inlined; `None` leaves the expression (and so its statement) to the closures.
    pub(super) fn pure_call(&mut self, e: E) -> Option<Val> {
        if !self.it.jit_inline_step || self.it.fast_off("inlinepure") {
            return None;
        }
        let Expression::Call { function: Expression::Identifier { name, .. }, arguments, .. } = e else { return None };
        let f = match self.reg().call(e) {
            Some(c) => c.site.f.clone(),
            None if super::kinds::mutant(self.it, "pureshadow") => self.it.modules[self.it.scope.module].funcs.get(name.as_str())?.clone(),
            None => return self.pure_refused(e, "the call site is not a registered module-function call (a local of that name, or not recorded)"),
        };
        if let Some(why) = self.pure_shape(&f, arguments) {
            return self.pure_refused(e, why);
        }
        if self.frames.len() >= super::lower_struct::MAX_INLINE {
            return self.pure_refused(e, "inline depth");
        }
        let mutated = self.it.param_mutation(&f);
        if mutated.iter().any(|m| *m) && !super::kinds::mutant(self.it, "puremut") {
            return self.pure_refused(e, "the callee mutates a parameter");
        }
        // arguments in the caller's frame, left to right, bound as the callee binds them
        let mut bound: Vec<(&'static str, Arg)> = Vec::new();
        for (p, (_, a)) in f.params.iter().zip(arguments.iter()) {
            let arg = match a {
                Expression::Identifier { name, .. } if matches!(self.lookup(name), Some(Bind::Handle(..))) => match self.lookup(name) {
                    Some(Bind::Handle(slot, c @ Class::Vec(_))) if self.vec_param(&p.type_) => Arg::Handle(*slot, c.clone()),
                    Some(Bind::Handle(slot, c @ (Class::Map(_) | Class::Struct(_)))) => Arg::Handle(*slot, c.clone()),
                    _ => return self.pure_refused(e, "a handle argument this inline does not bind (opaque, or a vector the parameter type converts)"),
                },
                a if self.struct_valued(a) => Arg::Struct(self.vexpr(a)?),
                a => Arg::Scalar(self.coerce_param(a, &p.type_)?),
            };
            bound.push((p.name.as_str(), arg));
        }
        // the walker changes a vector argument at the call only when its first element is an untyped literal
        for (_, arg) in &bound {
            if let Arg::Handle(slot, Class::Vec(_)) = arg {
                if !super::kinds::mutant(self.it, "pureguard") {
                    let s = self.k(*slot as i64);
                    self.call("vec_bind_ok", rt::vec_bind_ok as *const () as usize, &[s], false, true);
                }
            }
        }
        let base = self.scope_count();
        self.frames.push(base);
        self.push_scope();
        for (n, arg) in bound {
            match arg {
                Arg::Scalar(x) => {
                    let id = self.new_var(super::lower::NO_SLOT, x.ty, true);
                    self.def(id, x.v);
                    self.bind(n, Bind::Var(id));
                }
                Arg::Struct(v) => {
                    self.bind_struct(n, v, super::lower::NO_SLOT);
                }
                Arg::Handle(slot, c) => self.bind(n, Bind::Handle(slot, c)),
            }
        }
        let r = self.inline_body(&f);
        while self.scope_count() > base {
            self.pop_scope();
        }
        self.frames.pop();
        match r {
            Some(Out::Scalar(v)) => {
                self.pureinl = true;
                Some(v)
            }
            Some(Out::Struct(_)) => self.pure_refused(e, "a struct result"),
            None => self.pure_refused(e, "a callee statement or expression outside the subset"),
        }
    }

    /// Why `f` is not a pure helper machine code can inline from its declaration alone (`None`: it may be).
    fn pure_shape(&self, f: &Rc<FuncDef>, args: &[(Option<String>, E)]) -> Option<&'static str> {
        if f.ret.is_none() {
            return Some("no return value");
        }
        if !f.type_params.is_empty() || !f.decorators.is_empty() || f.is_async || f.is_extern || f.self_ty.is_some() {
            return Some("type parameters, decorators, async, extern or a method");
        }
        if f.params.len() != args.len() || args.iter().any(|(l, _)| l.is_some()) {
            return Some("arity or a labelled argument");
        }
        if f.params.iter().any(|p| p.name == "self" || !matches!(p.pattern, None | Some(Pattern::Identifier(_)))) {
            return Some("a parameter that is not a plain name");
        }
        None
    }

    /// Does binding a vector to a parameter of type `t` keep it a vector (`coerce` rebuilds at most its elements, which
    /// `rt::vec_bind_ok` rules out)? A vector passed to a string, option, result or set/map type is converted instead.
    fn vec_param(&self, t: &Type) -> bool {
        match self.it.resolve_alias(t) {
            Type::Reference(t) | Type::MutableReference(t) => self.vec_param(t),
            Type::Vec(_) | Type::Array(..) => true,
            _ => false,
        }
    }

    fn pure_refused(&mut self, e: E, why: &str) -> Option<Val> {
        if self.it.jit_debug {
            // the callee name's location (the call expression's own is where the parser finished it)
            let at = match e {
                Expression::Call { function: Expression::Identifier { location: Some(l), .. }, .. } => format!("{}:{}", l.file.display(), l.line),
                _ => String::new(),
            };
            eprintln!("[jit] call at {at}: not inlined (pure helper): {why}");
        }
        None
    }
}
