//! Phase 3: walk every body, track local bindings, and resolve each call expression.

use super::collect::{Body, BodyCode, Collected};
use super::def::{DefId, DefKind};
use super::lookup::{Found, Ns};
use super::paths::Ctx;
use super::res::{CallKind, CallResolution, ExprKey, FnRef, Reason, Res};
use super::uses::{expand_use, Binding, UseDecl};
use super::values::{Held, Holds, Values};
use crate::parser::ast::core::{EnumPatternBinding, Expression, MatchArm, Pattern, Statement};
use crate::parser::ast::operators::UnaryOp;
use super::res::{AmbiguousMethod, ExtensionCall, ExtensionCallKind, OpenTraitCall};
use crate::parser::Type;
use std::collections::{HashMap, HashSet};

/// What walking the bodies finds.
pub struct Walked {
    pub calls: Vec<CallResolution>,
    pub fn_refs: Vec<FnRef>,
    pub ambiguous_methods: Vec<AmbiguousMethod>,
    pub open_trait_calls: Vec<OpenTraitCall>,
    pub extension_calls: Vec<ExtensionCall>,
}

/// Resolve every call in every collected body.
pub fn resolve_bodies(c: &Collected<'_>) -> Walked {
    let mut out = Vec::new();
    let mut refs = Vec::new();
    let mut ambiguous = Vec::new();
    let mut open = Vec::new();
    let mut extensions = Vec::new();
    for body in &c.bodies {
        let generics: Vec<String> = body.generics.clone();
        let ctx = Ctx {
            module: body.module,
            impl_idx: body.impl_idx,
            trait_def: body.trait_def,
            generics: &generics,
            body_uses: Vec::new(),
        };
        let mut w = Walker {
            c,
            ctx,
            body,
            locals: vec![HashSet::new()],
            use_depths: Vec::new(),
            types: vec![HashMap::new()],
            values: Values::default(),
            binding: Holds::default(),
            out: &mut out,
            refs: &mut refs,
            ambiguous: &mut ambiguous,
            open: &mut open,
            extensions: &mut extensions,
        };
        w.run();
    }
    Walked {
        calls: out,
        fn_refs: refs,
        ambiguous_methods: ambiguous,
        open_trait_calls: open,
        extension_calls: extensions,
    }
}

/// A value's type, as far as finding the impls that answer a method call on it needs.
#[derive(Debug, Clone, PartialEq)]
enum Ty {
    /// A struct or enum of the program.
    Def(DefId),
    /// `Vec<T>`, `[T; N]`, `[T]`: its elements are `T`.
    Seq(Box<Ty>),
    /// `Option<T>` / `Result<T, E>`: `?`, `unwrap()` and `expect()` give `T`.
    Wrap(Box<Ty>),
}

struct Walker<'w, 'c, 'a> {
    c: &'c Collected<'a>,
    ctx: Ctx<'w>,
    body: &'w Body<'a>,
    locals: Vec<HashSet<String>>,
    /// Per import in `ctx.body_uses`: how many scopes were open where it is written.
    use_depths: Vec<usize>,
    /// The type of each local whose type the declarations fix (`None`: bound, type unknown), per scope like `locals`.
    types: Vec<HashMap<String, Option<Ty>>>,
    values: Values,
    /// What the pattern being bound takes its values from.
    binding: Holds,
    out: &'w mut Vec<CallResolution>,
    refs: &'w mut Vec<FnRef>,
    ambiguous: &'w mut Vec<AmbiguousMethod>,
    open: &'w mut Vec<OpenTraitCall>,
    extensions: &'w mut Vec<ExtensionCall>,
}

impl<'w, 'c, 'a> Walker<'w, 'c, 'a> {
    fn run(&mut self) {
        self.values.enter();
        let self_def = self.body_self_def();
        for p in self.body.params {
            self.bind(&p.name);
            if let Some(pat) = &p.pattern {
                self.bind_pattern(pat);
            }
            if p.pattern.is_none() {
                // `self` in an impl's method is the impl's type; in a trait's default method it is the generic `Self`
                let ty = if p.name == "self" { self_def.map(Ty::Def) } else { self.written_ty(Some(self.ctx.module), &p.type_, self_def) };
                self.set_type(&p.name, ty);
            }
        }
        match &self.body.code {
            BodyCode::Stmts(stmts) => self.block(stmts),
            BodyCode::Expr(e) => self.expr(e),
        }
    }

    fn bind(&mut self, name: &str) {
        if let Some(top) = self.locals.last_mut() {
            top.insert(name.to_string());
        }
        if let Some(top) = self.types.last_mut() {
            top.insert(name.to_string(), None);
        }
        self.values.bind(name, self.binding.clone());
    }

    /// Bind the names of `p`, whose values come out of `from`, walked since `mark`.
    fn bind_from(&mut self, p: &Pattern<'_>, from: &Expression<'_>, mark: usize) {
        self.binding = holding(from, self.values.since(mark));
        self.bind_pattern(p);
        self.binding = Holds::default();
    }

    fn set_type(&mut self, name: &str, ty: Option<Ty>) {
        if let Some(top) = self.types.last_mut() {
            top.insert(name.to_string(), ty);
        }
    }

    /// The type `Self` names in this body: the impl's type (none in a trait's default method or a free function).
    fn body_self_def(&self) -> Option<DefId> {
        self.body.impl_idx.and_then(|i| self.c.impls[i].self_def)
    }

    /// What a written type is, as far as method lookup cares, by `module`'s scope, or by this body's when `None` (`Self` is `self_def`): a struct or
    /// enum of the program, a sequence of one (`Vec<T>`, `[T; N]`, `[T]`), or an `Option`/`Result` around one.
    fn written_ty(&self, module: Option<DefId>, t: &Type, self_def: Option<DefId>) -> Option<Ty> {
        match t {
            Type::Reference(t) | Type::MutableReference(t) => self.written_ty(module, t, self_def),
            Type::Vec(e) | Type::Array(e, _) => Some(Ty::Seq(Box::new(self.written_ty(module, e, self_def)?))),
            Type::Option(e) | Type::Result(e, _) => Some(Ty::Wrap(Box::new(self.written_ty(module, e, self_def)?))),
            Type::Parameterized(n, args) => match (n.as_str(), args.first()) {
                ("Vec", Some(e)) => Some(Ty::Seq(Box::new(self.written_ty(module, e, self_def)?))),
                ("Option" | "Result", Some(e)) => Some(Ty::Wrap(Box::new(self.written_ty(module, e, self_def)?))),
                _ => self.named_def(module, n, self_def).map(Ty::Def),
            },
            Type::Custom(n) => self.named_def(module, n, self_def).map(Ty::Def),
            _ => None,
        }
    }

    /// The struct or enum a written type name denotes in `module`, in this body when `None` (`Self` is `self_def`).
    fn named_def(&self, module: Option<DefId>, name: &str, self_def: Option<DefId>) -> Option<DefId> {
        if name == "Self" {
            return self_def;
        }
        let mut segs: Vec<String> = name.split("::").map(str::to_string).collect();
        if module.is_none() {
            segs = self.c.through_body_use(&self.ctx, &segs, Ns::Type).unwrap_or(segs);
        }
        match self.c.resolve_type_path(module.unwrap_or(self.ctx.module), &segs).as_slice() {
            [Found::Def(d)] => {
                let d = *d;
                matches!(self.c.defs.get(d).kind, DefKind::Struct | DefKind::Enum).then_some(d)
            }
            _ => None,
        }
    }

    fn local_type(&self, name: &str) -> Option<Ty> {
        self.types.iter().rev().find_map(|m| m.get(name)).cloned().flatten()
    }

    /// The type of the value `e` evaluates to, where the program's declarations fix it: a local with a known type, a
    /// struct literal, the result of a function, associated function, enum variant or method whose declared return type
    /// names one, a field of a struct, an element of a sequence, and `?`, `unwrap()` or `expect()` on an `Option` or
    /// `Result`. `None` when the declarations do not say (generic parameters, closures, library values).
    fn ty_of(&self, e: &Expression<'_>) -> Option<Ty> {
        match e {
            Expression::Identifier { name, .. } if self.is_local(name) => self.local_type(name),
            Expression::StructLiteral { name, .. } => self.named_def(None, name, self.body_self_def()).map(Ty::Def),
            Expression::Call { function: Expression::Identifier { name, .. }, .. } => self.call_result_ty(name),
            Expression::MethodCall { object, method, .. } => self.method_result_ty(self.ty_of(object)?, method),
            Expression::FieldAccess { object, field, .. } => {
                let Ty::Def(d) = self.ty_of(object)? else { return None };
                let f = self.c.struct_decls.get(&d)?.fields.iter().find(|f| f.name == *field)?;
                self.written_ty(Some(self.c.defs.get(d).module), &f.field_type, Some(d))
            }
            Expression::Index { object, index, .. } if !matches!(index, Expression::Range { .. }) => match self.ty_of(object)? {
                Ty::Seq(t) => Some(*t),
                _ => None,
            },
            Expression::TryOp { expr, .. } => match self.ty_of(expr)? {
                Ty::Wrap(t) => Some(*t),
                _ => None,
            },
            Expression::Unary { op: UnaryOp::Ref | UnaryOp::MutRef | UnaryOp::Deref, operand, .. } => self.ty_of(operand),
            Expression::Array { elements, .. } => Some(Ty::Seq(Box::new(self.ty_of(elements.first()?)?))),
            Expression::MacroInvocation { name, args, .. } if name == "vec" => Some(Ty::Seq(Box::new(self.ty_of(args.first()?)?))),
            _ => None,
        }
    }

    /// The declared result of calling `f(..)` / `a::f(..)` / `T::new(..)` / `E::V(..)` / a tuple struct `P(..)`.
    fn call_result_ty(&self, name: &str) -> Option<Ty> {
        let res = if name.contains("::") {
            let segs: Vec<&str> = name.split("::").collect();
            self.c.resolve_path(&self.ctx, &segs)
        } else if self.is_local(name) {
            return None;
        } else {
            self.c.resolve_free(&self.ctx, name)
        };
        let Res::Def(id) = res else { return None };
        let def = self.c.defs.get(id);
        match def.kind {
            DefKind::Fn | DefKind::ExternFn => self.returns(id, def.module, None),
            DefKind::AssocFn { owner } | DefKind::Method { owner } => {
                let imp = self.c.impls.iter().find(|i| i.def == owner)?;
                self.returns(id, imp.module, imp.self_def)
            }
            DefKind::Variant { owner } => Some(Ty::Def(owner)),
            DefKind::Struct => Some(Ty::Def(id)),
            _ => None,
        }
    }

    fn returns(&self, f: DefId, module: DefId, self_def: Option<DefId>) -> Option<Ty> {
        let decl = self.c.decls.get(&f)?;
        self.written_ty(Some(module), decl.return_type.as_ref()?, self_def)
    }

    /// The declared result of `x.method(..)` for `x` of type `recv`: the method of the type's impls (inherent first; one
    /// trait's otherwise) or a trait's default, with `Self` the type; for an `Option`/`Result`, `unwrap()`/`expect()`.
    fn method_result_ty(&self, recv: Ty, method: &str) -> Option<Ty> {
        let d = match recv {
            Ty::Def(d) => d,
            Ty::Wrap(t) if matches!(method, "unwrap" | "expect") => return Some(*t),
            Ty::Seq(_) if matches!(method, "iter" | "iter_mut" | "into_iter" | "clone") => return Some(recv),
            _ => return None,
        };
        let mut found: Vec<Ty> = Vec::new();
        for &i in self.c.impls_of.get(&d).into_iter().flatten() {
            let imp = &self.c.impls[i];
            let fns = imp.fns.iter().copied().filter(|f| self.c.defs.get(*f).name == method);
            let tys: Vec<Option<Ty>> = fns.map(|f| self.returns(f, imp.module, Some(d))).collect();
            if imp.trait_def.is_none() && !tys.is_empty() {
                return tys.into_iter().next().flatten(); // an inherent method wins
            }
            found.extend(tys.into_iter().flatten());
            if let (Some(tr), true) = (imp.trait_def, imp.fns.iter().all(|f| self.c.defs.get(*f).name != method)) {
                let decl = self.c.trait_decls.get(&tr);
                if let Some(m) = decl.and_then(|t| t.methods.iter().find(|m| m.name == method && m.body.is_some())) {
                    found.extend(m.return_type.as_ref().and_then(|t| self.written_ty(Some(self.c.defs.get(tr).module), t, Some(d))));
                }
            }
        }
        found.dedup();
        match found.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        }
    }

    /// Is trait `tr` in scope in the current module: declared there, imported under some name, or brought in by a glob
    /// (`use a::*` makes `a`'s traits callable on a value just as `use a::Port` does)?
    fn trait_in_scope(&self, tr: DefId) -> bool {
        let module = self.ctx.module;
        if self.c.defs.get(tr).module == module {
            return true;
        }
        let by_body = |u: &UseDecl| match &u.binding {
            Binding::Named(_) => self.c.resolve_type_path(module, &u.segments).contains(&Found::Def(tr)),
            Binding::Glob => {
                let mut path = u.segments.clone();
                path.push(self.c.defs.get(tr).name.clone());
                self.c.resolve_type_path(module, &path).contains(&Found::Def(tr))
            }
        };
        if self.ctx.body_uses.iter().any(by_body) {
            return true;
        }
        let Some(scope) = self.c.modules.get(&module) else { return false };
        scope.uses.iter().any(|u| match &u.binding {
            Binding::Named(n) => self.c.lookup(module, n, Ns::Type).contains(&Found::Def(tr)),
            Binding::Glob => {
                let name = &self.c.defs.get(tr).name;
                self.c.lookup(module, name, Ns::Type).contains(&Found::Def(tr))
            }
        })
    }

    /// `x.m(..)` where the type of `x` (whatever expression it is, see [`Self::ty_of`]) has no inherent `m` and two
    /// traits in scope provide one (E0034).
    fn check_ambiguous(&mut self, call: &Expression<'_>, object: &Expression<'_>, method: &str) {
        let ty = match self.ty_of(object) {
            Some(Ty::Def(ty)) => ty,
            Some(_) => return, // a sequence's or an option's methods are the library's
            None => return self.open_call(call, object, method),
        };
        let mut providers: Vec<DefId> = Vec::new();
        // extension methods (an inherent impl another package adds to the type), by package: imported here or not
        let own_package = self.c.crate_root_of(self.c.defs.get(ty).module);
        let (mut imported, mut hidden): (Vec<DefId>, Vec<DefId>) = (Vec::new(), Vec::new());
        for &i in self.c.impls_of.get(&ty).into_iter().flatten() {
            let imp = &self.c.impls[i];
            let defines = imp.fns.iter().any(|f| self.c.defs.get(*f).name == method);
            match imp.trait_def {
                None if defines => {
                    let package = self.c.crate_root_of(imp.module);
                    if package == own_package {
                        return; // the type's own inherent method wins over every extension and trait
                    }
                    let list = if self.c.package_visible_in(self.ctx.module, package) {
                        &mut imported
                    } else {
                        &mut hidden
                    };
                    if !list.contains(&package) {
                        list.push(package);
                    }
                }
                None => {}
                Some(tr) => {
                    let default = self.c.members.get(&tr).into_iter().flatten().any(|m| {
                        let d = self.c.defs.get(*m);
                        d.name == method && matches!(d.kind, DefKind::TraitMethod { .. })
                    });
                    if (defines || default) && !providers.contains(&tr) {
                        providers.push(tr);
                    }
                }
            }
        }
        let visible: Vec<DefId> = providers.into_iter().filter(|t| self.trait_in_scope(*t)).collect();
        let ext_kind = match (imported.len(), hidden.is_empty(), visible.is_empty()) {
            (2.., _, _) => Some((ExtensionCallKind::Ambiguous, imported)),
            (1, _, _) => return, // the one imported package's method answers
            (0, false, true) => Some((ExtensionCallKind::NotImported, hidden)),
            _ => None,
        };
        if let Some((kind, packages)) = ext_kind {
            self.extensions.push(ExtensionCall {
                method: method.to_string(),
                ty: self.c.defs.get(ty).name.clone(),
                packages: packages.iter().map(|p| self.c.package_name(*p)).collect(),
                kind,
                key: ExprKey(call as *const Expression<'_> as usize),
            });
            return;
        }
        if visible.len() > 1 {
            self.ambiguous.push(AmbiguousMethod {
                method: method.to_string(),
                ty: self.c.defs.get(ty).name.clone(),
                traits: visible.iter().map(|t| self.c.defs.get(*t).path.clone()).collect(),
                key: ExprKey(call as *const Expression<'_> as usize),
            });
        }
    }

    /// `x.m(..)` whose receiver's type the declarations do not fix: when two or more traits in scope declare `m`, record
    /// it for the interpreter, which knows the receiver's type when the call runs ([`OpenTraitCall`]). `self` in a trait's
    /// default method is not one: there `Self`'s bounds decide, not the traits in scope.
    fn open_call(&mut self, call: &Expression<'_>, object: &Expression<'_>, method: &str) {
        if self.body.impl_idx.is_none() && self.body.trait_def.is_some() && matches!(object, Expression::Identifier { name, .. } if name == "self") {
            return;
        }
        let mut traits: Vec<DefId> = Vec::new();
        for &m in self.c.methods_by_name.get(method).into_iter().flatten() {
            let d = self.c.defs.get(m);
            if let (DefKind::TraitMethod { owner }, true) = (d.kind, d.has_self) {
                if !traits.contains(&owner) && self.trait_in_scope(owner) {
                    traits.push(owner);
                }
            }
        }
        if traits.len() > 1 {
            self.open.push(OpenTraitCall { method: method.to_string(), traits, key: ExprKey(call as *const Expression<'_> as usize) });
        }
    }

    /// Is `name` a local here? An import in an inner block hides an outer local; a local hides an import of its own block.
    fn is_local(&self, name: &str) -> bool {
        let Some(bound) = self.locals.iter().rposition(|s| s.contains(name)) else { return false };
        let imports = self.ctx.body_uses.iter().zip(&self.use_depths);
        !imports.filter(|(u, _)| matches!(&u.binding, Binding::Named(n) if n == name)).any(|(_, depth)| *depth > bound + 1)
    }

    fn scoped<F: FnOnce(&mut Self)>(&mut self, f: F) {
        self.locals.push(HashSet::new());
        self.types.push(HashMap::new());
        self.values.enter();
        let imports = self.use_depths.len();
        f(self);
        self.use_depths.truncate(imports);
        self.ctx.body_uses.truncate(imports);
        self.values.leave();
        self.types.pop();
        self.locals.pop();
    }

    fn block(&mut self, stmts: &[&Statement<'_>]) {
        self.scoped(|w| {
            // an import counts for its whole block, also above the line that writes it
            for s in stmts {
                if let Statement::Use { path, alias, location, .. } = s {
                    w.bind_body_use(path, alias, location);
                }
            }
            // of one block's imports a named one is nearer than a glob, whichever is written first
            let first = w.use_depths.partition_point(|depth| *depth < w.locals.len());
            w.ctx.body_uses[first..].sort_by_key(|u| u.binding != Binding::Glob);
            for s in stmts {
                w.stmt(s);
            }
        });
    }

    fn stmt(&mut self, s: &Statement<'_>) {
        match s {
            Statement::Let {
                pattern,
                value,
                else_block,
                type_,
                ..
            } => {
                let mark = self.values.mark();
                self.expr(value);
                if let Some(eb) = else_block {
                    self.block(eb);
                }
                // the type before the binding: `let t = t.inner` reads the outer `t`
                let ty = match (pattern, else_block, type_) {
                    (Pattern::Identifier(_) | Pattern::MutBinding(_), None, Some(t)) => self.written_ty(None, t, self.body_self_def()),
                    (Pattern::Identifier(_) | Pattern::MutBinding(_), None, None) => self.ty_of(value),
                    _ => None,
                };
                self.bind_from(pattern, value, mark);
                if let Pattern::Identifier(n) | Pattern::MutBinding(n) = pattern {
                    self.set_type(n, ty);
                }
            }
            Statement::Const { name, value, .. } | Statement::Static { name, value, .. } => {
                let mark = self.values.mark();
                self.expr(value);
                self.bind_from(&Pattern::Identifier(name.clone()), value, mark);
            }
            Statement::Assignment { target, value, .. } => {
                self.expr(target);
                let mark = self.values.mark();
                self.expr(value);
                self.also_holds(target, mark);
            }
            Statement::Return { value, .. } => {
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            Statement::Expression { expr, .. } => self.expr(expr),
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.expr(condition);
                self.block(then_block);
                if let Some(eb) = else_block {
                    self.block(eb);
                }
            }
            Statement::Match { value, arms, .. } => {
                let mark = self.values.mark();
                self.expr(value);
                let held = holding(value, self.values.since(mark));
                let ty = self.ty_of(value);
                for arm in arms {
                    self.arm(arm, ty.as_ref(), &held);
                }
            }
            Statement::For {
                pattern,
                iterable,
                body,
                ..
            } => {
                let mark = self.values.mark();
                self.expr(iterable);
                let mut held = holding(iterable, self.values.since(mark));
                held.open |= held.fns.is_empty() && matches!(iterable, Expression::Identifier { .. });
                let elem = match self.ty_of(iterable) {
                    Some(Ty::Seq(t)) => Some(*t),
                    _ => None,
                };
                self.scoped(|w| {
                    w.binding = held;
                    w.bind_pattern(pattern);
                    w.binding = Holds::default();
                    if let Pattern::Identifier(n) | Pattern::MutBinding(n) | Pattern::Ref(n) | Pattern::RefMut(n) = pattern {
                        w.set_type(n, elem);
                    }
                    w.block(body);
                });
            }
            Statement::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.block(body);
            }
            Statement::Loop { body, .. } => self.block(body),
            Statement::Defer { statement, .. } => self.stmt(statement),
            Statement::Use { .. } | Statement::Break { .. } | Statement::Continue { .. } => {}
        }
    }

    /// `use a::b::f` / `use a::b::{f, g}` / `use a::f as h` / `use a::*` inside a body: in scope in its block.
    /// The path may start at an import of the body itself (`use std::fs` then `use fs::read`).
    fn bind_body_use(&mut self, path: &[String], alias: &Option<String>, location: &Option<crate::source_map::Location>) {
        for mut u in expand_use(path, alias, false, location) {
            if let Some(full) = self.c.through_body_use(&self.ctx, &u.segments, Ns::Type) {
                u.segments = full;
            }
            self.ctx.body_uses.push(u);
            self.use_depths.push(self.locals.len());
        }
    }

    /// A match arm over a value of type `ty`: `x` binds the value, `Some(x)` / `Ok(x)` what an `Option`/`Result` holds.
    fn arm(&mut self, arm: &MatchArm<'_>, ty: Option<&Ty>, held: &Holds) {
        self.scoped(|w| {
            w.binding = held.clone();
            w.bind_pattern(&arm.pattern);
            w.binding = Holds::default();
            match (&arm.pattern, ty) {
                (Pattern::Identifier(n) | Pattern::MutBinding(n), Some(t)) => w.set_type(n, Some(t.clone())),
                (Pattern::EnumVariant(v, EnumPatternBinding::Single(n)), Some(Ty::Wrap(t))) if v == "Some" || v == "Ok" => {
                    w.set_type(n, Some((**t).clone()))
                }
                _ => {}
            }
            if let Some(g) = arm.guard {
                w.expr(g);
            }
            w.expr(arm.body);
        });
    }

    fn bind_pattern(&mut self, p: &Pattern<'_>) {
        match p {
            Pattern::Identifier(n)
            | Pattern::Ref(n)
            | Pattern::RefMut(n)
            | Pattern::MutBinding(n) => self.bind(n),
            Pattern::Tuple(ps) | Pattern::Or(ps) => ps.iter().for_each(|q| self.bind_pattern(q)),
            Pattern::Reference(q) => self.bind_pattern(q),
            Pattern::EnumVariant(_, b) => self.bind_enum_binding(b),
            Pattern::Wildcard | Pattern::Literal(_) | Pattern::Range { .. } => {}
        }
    }

    fn bind_enum_binding(&mut self, b: &EnumPatternBinding<'_>) {
        match b {
            EnumPatternBinding::Single(n) => self.bind(n),
            EnumPatternBinding::Tuple(ps) => ps.iter().for_each(|q| self.bind_pattern(q)),
            EnumPatternBinding::Struct(fields, _) => {
                fields.iter().for_each(|(_, q)| self.bind_pattern(q))
            }
            EnumPatternBinding::None | EnumPatternBinding::Wildcard => {}
        }
    }

    fn expr(&mut self, e: &Expression<'_>) {
        match e {
            Expression::Call {
                function,
                arguments,
                location,
            } => {
                self.call(e, function, arguments.len(), location);
                arguments.iter().for_each(|(_, a)| self.expr(a));
            }
            Expression::MethodCall {
                object,
                method,
                arguments,
                location,
                ..
            } => {
                if !self.module_dot_call(e, object, method, arguments.len()) {
                    self.expr(object);
                    self.check_ambiguous(e, object, method);
                    self.method_call(e, method, arguments.len(), location);
                }
                let mark = self.values.mark();
                arguments.iter().for_each(|(_, a)| self.expr(a));
                // `fs.push(load)`: a function handed to a method can end up in the value
                self.also_holds(object, mark);
            }
            Expression::Closure {
                parameters, body, ..
            } => self.scoped(|w| {
                // a typed parameter is written `name: type` (`f: fn(int) -> int`): the binding is the name
                parameters.iter().for_each(|p| w.bind(p.split(':').next().unwrap_or(p).trim().trim_start_matches("mut ")));
                w.expr(body);
            }),
            Expression::Block { statements, .. } => self.block(statements),
            Expression::Identifier { name, .. } => self.fn_ref(e, name),
            Expression::FieldAccess { object: Expression::Identifier { name, .. }, field, .. } if self.names_module(name) => {
                self.fn_ref(e, &format!("{name}::{field}"))
            }
            _ => self.expr_children(e),
        }
    }

    fn expr_children(&mut self, e: &Expression<'_>) {
        match e {
            Expression::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            Expression::Unary { operand, .. } => self.expr(operand),
            Expression::FieldAccess { object, .. } => self.expr(object),
            Expression::StructLiteral { fields, .. } => {
                fields.iter().for_each(|(_, v)| self.expr(v))
            }
            Expression::MapLiteral { pairs, .. } => pairs.iter().for_each(|(k, v)| {
                self.expr(k);
                self.expr(v);
            }),
            Expression::Range { start, end, .. } => {
                self.expr(start);
                self.expr(end);
            }
            Expression::Cast { expr, .. }
            | Expression::TryOp { expr, .. }
            | Expression::Await { expr, .. }
            | Expression::AsyncCall { expr, .. }
            | Expression::SpawnCall { expr, .. } => self.expr(expr),
            Expression::Index { object, index, .. } => {
                self.expr(object);
                self.expr(index);
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                elements.iter().for_each(|x| self.expr(x))
            }
            Expression::MacroInvocation { args, .. } => args.iter().for_each(|x| self.expr(x)),
            Expression::Scope { body, .. } => self.expr(body),
            Expression::Select { arms, .. } => {
                for a in arms {
                    if let Some(s) = a.source {
                        self.expr(s);
                    }
                    self.scoped(|w| {
                        w.bind_pattern(&a.pattern);
                        w.expr(a.body);
                    });
                }
            }
            _ => {}
        }
    }

    /// A function, or a `const` that can hold one, used as a value: `load`, `mod::f`, `Type::new`, `std::fs::write`.
    fn fn_ref(&mut self, e: &Expression<'_>, name: &str) {
        if self.is_local(name) {
            return self.values.name_local(name);
        }
        let res = if name.contains("::") {
            let segs: Vec<&str> = name.split("::").collect();
            self.c.resolve_path(&self.ctx, &segs)
        } else {
            self.c.resolve_free(&self.ctx, name)
        };
        self.name_value(e, name, &res);
    }

    fn name_value(&mut self, e: &Expression<'_>, name: &str, res: &Res) {
        let can_be_called = match res {
            Res::Def(id) => matches!(
                self.c.defs.get(*id).kind,
                DefKind::Fn | DefKind::ExternFn | DefKind::Method { .. } | DefKind::AssocFn { .. } | DefKind::TraitMethod { .. } | DefKind::Const | DefKind::Static
            ),
            Res::Unresolved(Reason::External(_) | Reason::GenericDispatch(_)) | Res::Prim(_) | Res::MethodCandidates(_) | Res::Ambiguous(_) => true,
            _ => false,
        };
        if can_be_called {
            let f = FnRef { enclosing: self.body.owner, callee: name.to_string(), res: res.clone(), location: e.location() };
            self.values.name(f.clone());
            self.refs.push(f);
        }
    }

    /// The local under `place` (`f`, `j` in `j.run`, `fs` in `fs[0]`) can hold the functions named since `mark` too.
    fn also_holds(&mut self, place: &Expression<'_>, mark: usize) {
        match place {
            Expression::Identifier { name, .. } if self.is_local(name) => self.values.add(name, mark),
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => self.also_holds(object, mark),
            Expression::Unary { operand, .. } => self.also_holds(operand, mark),
            _ => {}
        }
    }

    /// Is `name` a module here, not a local (`fs` in `fs.write`)?
    fn names_module(&self, name: &str) -> bool {
        !name.contains("::") && !self.is_local(name) && !self.c.lookup_in_body(&self.ctx, name, Ns::Type).is_empty()
    }

    fn push(&mut self, e: &Expression<'_>, kind: CallKind, callee: String, argc: usize, res: Res) {
        self.push_with_callee(e, e, kind, callee, argc, res)
    }

    fn push_with_callee(&mut self, e: &Expression<'_>, f: &Expression<'_>, kind: CallKind, callee: String, argc: usize, res: Res) {
        let segs: Vec<String> = callee.split("::").map(str::to_string).collect();
        let path = match kind {
            CallKind::Free | CallKind::Path if !matches!(res, Res::Local(_)) => self.c.through_body_use(&self.ctx, &segs, Ns::Value).unwrap_or(segs),
            _ => segs,
        };
        self.out.push(CallResolution {
            key: ExprKey(e as *const Expression<'_> as usize),
            callee_key: ExprKey(f as *const Expression<'_> as usize),
            kind,
            callee,
            path,
            arg_count: argc,
            enclosing: self.body.owner,
            module: self.body.module,
            location: e.location(),
            res,
            str_args: literal_string_args(e),
            ident_args: ident_args(e),
            held: Held::default(),
        });
    }

    fn call(
        &mut self,
        call: &Expression<'_>,
        callee: &Expression<'_>,
        argc: usize,
        _loc: &Option<crate::source_map::Location>,
    ) {
        let Expression::Identifier { name, .. } = callee else {
            let mark = self.values.mark();
            self.expr(callee);
            let held = holding(callee, self.values.since(mark));
            self.push(
                call,
                CallKind::Dynamic,
                "<expr>".into(),
                argc,
                Res::Unresolved(Reason::Dynamic),
            );
            return self.reaches(held);
        };
        if !name.contains("::") {
            let res = if self.is_local(name) {
                Res::Local(name.clone())
            } else {
                self.c.resolve_free(&self.ctx, name)
            };
            let held = self.values.of_local(name);
            let local = matches!(res, Res::Local(_));
            self.push_value_call(call, callee, CallKind::Free, name, argc, res);
            if local {
                self.reaches(held);
            }
            return;
        }
        let segs: Vec<&str> = name.split("::").collect();
        let res = self.c.resolve_path(&self.ctx, &segs);
        self.push_value_call(call, callee, CallKind::Path, name, argc, res);
    }

    /// The call pushed last goes through a value that can hold `held`.
    fn reaches(&mut self, holds: Holds) {
        if let Some(c) = self.out.last_mut() {
            c.held = self.values.held(holds);
        }
    }

    /// Push a call by name. A `const` called (`WRITE(..)`) is a value too.
    fn push_value_call(&mut self, call: &Expression<'_>, callee: &Expression<'_>, kind: CallKind, name: &str, argc: usize, res: Res) {
        let of_const = matches!(&res, Res::Def(id) if matches!(self.c.defs.get(*id).kind, DefKind::Const | DefKind::Static));
        let mark = self.values.mark();
        if of_const {
            self.name_value(callee, name, &res);
        }
        self.push_with_callee(call, callee, kind, name.to_string(), argc, res);
        if of_const {
            self.reaches(Holds { fns: self.values.since(mark), open: false });
        }
    }

    /// `fs.write(..)` with `use std::fs` (or a program module `util.save()`): the same call as `fs::write(..)` / `util::save()`,
    /// resolved the same way, so every pass that reads calls (effects, taint) sees one spelling. Only when the receiver is a name
    /// in scope that is not a local, and the path resolves outside the program (std, runtime) or to a function.
    fn module_dot_call(&mut self, e: &Expression<'_>, object: &Expression<'_>, method: &str, argc: usize) -> bool {
        let Expression::Identifier { name, .. } = object else { return false };
        if !self.names_module(name) {
            return false;
        }
        let res = self.c.resolve_path(&self.ctx, &[name.as_str(), method]);
        let is_module_fn = match &res {
            Res::Unresolved(Reason::External(_)) => true,
            Res::Def(id) => matches!(self.c.defs.get(*id).kind, DefKind::Fn | DefKind::ExternFn),
            _ => false,
        };
        if is_module_fn {
            self.push(e, CallKind::Path, format!("{name}::{method}"), argc, res);
        }
        is_module_fn
    }

    fn method_call(
        &mut self,
        call: &Expression<'_>,
        method: &str,
        argc: usize,
        _loc: &Option<crate::source_map::Location>,
    ) {
        let cands: Vec<_> = self
            .c
            .methods_by_name
            .get(method)
            .into_iter()
            .flatten()
            .copied()
            .filter(|d| {
                let def = self.c.defs.get(*d);
                def.has_self && def.arity == argc && !matches!(def.kind, DefKind::AssocFn { .. })
            })
            .collect();
        let res = if cands.is_empty() {
            Res::Unresolved(Reason::NoMethodCandidate(method.to_string()))
        } else {
            Res::MethodCandidates(cands)
        };
        self.push(call, CallKind::Method, method.to_string(), argc, res);
    }
}

/// What a value read from `from` can hold, `named` being the functions named in it. A closure holds only itself: its
/// body's calls are already those of the function that contains it.
fn holding(from: &Expression<'_>, named: Vec<u32>) -> Holds {
    match from {
        Expression::Closure { .. } => Holds::default(),
        Expression::Unary { operand, .. } => holding(operand, named),
        Expression::FieldAccess { .. } | Expression::Index { .. } | Expression::MethodCall { .. } => Holds { open: named.is_empty(), fns: named },
        _ => Holds { fns: named, open: false },
    }
}

/// Plain string-literal arguments of a call expression (`None` for anything computed or interpolated).
fn literal_string_args(e: &Expression<'_>) -> Vec<Option<String>> {
    use crate::parser::ast::literals::Literal;
    let args = match e {
        Expression::Call { arguments, .. } | Expression::MethodCall { arguments, .. } => arguments,
        _ => return Vec::new(),
    };
    args.iter()
        .map(|(_, a)| match a {
            Expression::Literal { value: Literal::String(s), .. } if !s.contains("${") => Some(s.clone()),
            _ => None,
        })
        .collect()
}

/// Plain identifier arguments of a call expression.
fn ident_args(e: &Expression<'_>) -> Vec<Option<String>> {
    let args = match e {
        Expression::Call { arguments, .. } | Expression::MethodCall { arguments, .. } => arguments,
        _ => return Vec::new(),
    };
    args.iter()
        .map(|(_, a)| match a {
            Expression::Identifier { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect()
}
