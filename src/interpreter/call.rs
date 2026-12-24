//! Name resolution and calls: functions, methods, closures, enum constructors, builtins.

use super::analysis;
use super::builtins::{Kind, MethodImpl};
use super::engine::*;
use super::error::{semantic, unsupported, Ctl, R};
use super::place::deref_value;
use super::type_keys::TypeKey;
use super::value::*;
use crate::parser::{Expression, Pattern, Type};
use crate::source_map::Location;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

pub(crate) enum Resolved {
    Func(Rc<FuncDef>),
    Const(usize, String),
    Variant(String, usize),
    TupleStruct(String),
    Builtin(String),
}

/// The refusal of a name that more than one glob brings in (rustc: E0659).
pub(super) fn ambiguous_globs(written: &str, found: &[String]) -> String {
    format!("`{written}` is ambiguous: `{}`", found.join("` or `"))
}

impl Interpreter {
    // ------------------------------------------------------------------
    // Name resolution
    // ------------------------------------------------------------------

    fn follow_import(&mut self, imp: Import, rest: &[&str]) -> R<Option<Resolved>> {
        match imp {
            Import::Std(p) => {
                let mut full = p;
                for r in rest {
                    full.push_str("::");
                    full.push_str(r);
                }
                Ok(Some(Resolved::Builtin(full)))
            }
            Import::Module(m) => {
                if rest.is_empty() {
                    Ok(None)
                } else {
                    self.resolve_in(m, rest)
                }
            }
            Import::Both(module, item_module, name) => {
                if rest.is_empty() {
                    self.resolve_in(item_module, &[name.as_str()])
                } else {
                    self.resolve_in(module, rest)
                }
            }
            Import::Item(m, name) => {
                let mut segs: Vec<&str> = name.split("::").collect();
                segs.extend_from_slice(rest);
                self.resolve_in(m, &segs)
            }
        }
    }

    /// The module `crate::` names from inside `module`: its dependency crate's root, else the program root.
    pub(crate) fn crate_root_module(&self, module: usize) -> usize {
        let mut top = module;
        while let Some(p) = self.modules[top].parent {
            if p == 0 {
                break;
            }
            top = p;
        }
        if top != 0 && self.modules[top].parent == Some(0) && self.dep_crates.contains(&self.modules[top].name) {
            top
        } else {
            0
        }
    }

    /// The crate name of the package `module` belongs to: the program's own library name or a dependency's.
    pub(crate) fn crate_name_of(&self, module: usize) -> Option<String> {
        match self.crate_root_module(module) {
            0 => self.root_crate.clone(),
            r => Some(self.modules[r].name.clone()),
        }
    }

    /// An external path as the crate host keys it: `crate::x::f` in a module of package `hy` is `hy::x::f`.
    pub(crate) fn external_path(&self, module: usize, segs: &[String]) -> String {
        match (segs.first().map(String::as_str), self.crate_name_of(module)) {
            (Some("crate"), Some(name)) if segs.len() > 1 => format!("{name}::{}", segs[1..].join("::")),
            _ => segs.join("::"),
        }
    }

    pub(crate) fn resolve_in(&mut self, module: usize, segs: &[&str]) -> R<Option<Resolved>> {
        // a glob in a function body is nearer than the enclosing module's items, not than a named import of the body
        let near = self.modules[module].fallback.is_some() && !self.imported_in_body(module, segs);
        if near {
            if let Some(r) = self.resolve_in_globs(module, segs)? {
                return Ok(Some(r));
            }
        }
        if let Some(r) = self.resolve_in_module(module, segs)? {
            return Ok(Some(r));
        }
        // a function-body `use` overlay falls through to the module it was written in
        match self.modules[module].fallback {
            Some(fb) => self.resolve_in(fb, segs),
            None => self.resolve_in_globs(module, segs),
        }
    }

    /// Does a function-body `use` that `module` overlays bind the first of `segs` by name?
    pub(super) fn imported_in_body(&self, module: usize, segs: &[&str]) -> bool {
        let Some(first) = segs.first() else { return false };
        let mut base = module;
        while let Some(fb) = self.modules[base].fallback {
            base = fb;
        }
        self.modules[module].imports.contains_key(*first) && !self.modules[base].imports.contains_key(*first)
    }

    fn resolve_in_globs(&self, module: usize, segs: &[&str]) -> R<Option<Resolved>> {
        let mut found = self.glob_functions(module, &segs.join("::"));
        if found.len() > 1 && found.iter().any(|p| self.is_crate_fn(p)) {
            return Err(semantic(ambiguous_globs(&segs.join("::"), &found)));
        }
        Ok((!found.is_empty()).then(|| Resolved::Builtin(found.swap_remove(0))))
    }

    /// The globs written in `module` itself. The overlay of a function-body `use` starts with a copy of the enclosing
    /// module's, which that module answers for.
    pub(super) fn own_globs(&self, module: usize) -> &[String] {
        let m = &self.modules[module];
        let inherited = m.fallback.map_or(0, |fb| self.modules[fb].std_globs.len());
        m.std_globs.get(inherited..).unwrap_or_default()
    }

    /// The functions outside the program that `written` names through the globs of `module`: `info` after
    /// `use std::log::*`, `distance` or `Counter::new` after `use strsim::*` (ADR-0031).
    pub(super) fn glob_functions(&self, module: usize, written: &str) -> Vec<String> {
        // `Counter::new` is not the crate's when `module`'s own scope binds a `Counter` of the program
        let own_type = written
            .split_once("::")
            .is_some_and(|(t, _)| self.scope_binds_type(module, t));
        let mut out: Vec<String> = Vec::new();
        for path in self.own_globs(module).iter().filter(|_| !own_type).map(|g| format!("{g}::{written}")) {
            let there = self.is_crate_fn(&path) || (!written.contains("::") && self.builtins.has_function(&path));
            if there && !out.contains(&path) {
                out.push(path);
            }
        }
        out
    }

    /// Does the scope of `module` itself bind `t` to a struct, enum or trait of the program: one it declares, one a `use`
    /// names, or one a glob of a program module brings in? Decided by declarations, as the compiled build's scope
    /// decides it: a `Counter` declared in a module this one cannot see does not hide a crate glob's `Counter`.
    /// The overlay of a function-body `use` answers only for what the body binds; the lookup asks the enclosing module
    /// after it.
    pub(super) fn scope_binds_type(&self, module: usize, t: &str) -> bool {
        match self.modules[module].fallback {
            Some(_) => {
                (self.imported_in_body(module, &[t]) && self.import_binds_type(module, t, 0))
                    || self.glob_binds_type(module, t, 0)
            }
            None => self.binds_type_in(module, t, 0),
        }
    }

    fn binds_type_in(&self, m: usize, t: &str, depth: usize) -> bool {
        self.declares_type(m, t)
            || self.import_binds_type(m, t, depth)
            || self.glob_binds_type(m, t, depth)
    }

    /// Is `t` a struct, enum or trait that module `m` declares?
    fn declares_type(&self, m: usize, t: &str) -> bool {
        let key = self.declared_type_key(m, t);
        let home = self
            .structs
            .get(&key)
            .map(|d| d.module)
            .or_else(|| self.enums.get(&key).map(|d| d.module))
            .or_else(|| self.trait_methods.get(&key).map(|(tm, _)| *tm));
        home == Some(m)
    }

    /// Does a `use` of `m` name `t` as a type of the program (`use shapes::Counter`, `use shapes::Point as Counter`)?
    fn import_binds_type(&self, m: usize, t: &str, depth: usize) -> bool {
        match self.modules[m].imports.get(t) {
            Some(Import::Item(m2, name) | Import::Both(_, m2, name))
                if depth < 8 && !(*m2 == m && name == t) =>
            {
                self.binds_type_in(*m2, name, depth + 1)
            }
            _ => false,
        }
    }

    /// Does a glob of a program module written in `m` bring in a type `t`?
    fn glob_binds_type(&self, m: usize, t: &str, depth: usize) -> bool {
        depth < 8
            && self.modules[m]
                .prog_globs
                .iter()
                .any(|&g| g != m && self.binds_type_in(g, t, depth + 1))
    }

    /// The functions outside the program that a call written `written` in `module` can run: the one a named import or a
    /// crate's own name (`strsim::distance`) gives, else each one a glob brings in. More than one is ambiguous (E0659).
    pub(crate) fn functions_in_reach(&self, module: usize, written: &str) -> Vec<String> {
        let (first, rest) = written.split_once("::").map_or((written, None), |(f, r)| (f, Some(r)));
        let named = match self.modules[module].imports.get(first) {
            Some(Import::Std(p)) => rest.map_or_else(|| p.clone(), |r| format!("{p}::{r}")),
            Some(_) => return Vec::new(),
            None if self.is_crate_fn(written) => written.to_string(),
            None => return self.glob_functions(module, written),
        };
        vec![named]
    }

    fn resolve_in_module(&mut self, module: usize, segs: &[&str]) -> R<Option<Resolved>> {
        if segs.is_empty() {
            return Ok(None);
        }
        let first = segs[0];
        let rest = &segs[1..];
        let mut module = module;
        let mut first = first.to_string();
        let mut rest: Vec<&str> = rest.to_vec();
        let mut is_key = false; // `Self` already names a type key
        match first.as_str() {
            "Self" => {
                if let Some(t) = self.scope.self_ty.clone() {
                    first = t.to_string();
                    is_key = true;
                }
            }
            "crate" => {
                if rest.is_empty() {
                    return Ok(None);
                }
                module = self.crate_root_module(module);
                first = rest[0].to_string();
                rest = rest[1..].to_vec();
            }
            "self" => {
                if rest.is_empty() {
                    return Ok(None);
                }
                first = rest[0].to_string();
                rest = rest[1..].to_vec();
            }
            "super" => {
                if rest.is_empty() {
                    return Ok(None);
                }
                module = self.modules[module].parent.unwrap_or(0);
                first = rest[0].to_string();
                rest = rest[1..].to_vec();
                // `super::super::x`, `super::self::x`
                while (first == "super" || first == "self") && !rest.is_empty() {
                    if first == "super" {
                        module = self.modules[module].parent.unwrap_or(0);
                    }
                    first = rest[0].to_string();
                    rest = rest[1..].to_vec();
                }
            }
            _ => {}
        }
        if let Some(Type::Custom(n)) = self.type_aliases.get(&first) {
            first = n.clone();
        }
        if !is_key && !self.dup_types.is_empty() {
            if let TypeKey::Key(k) = self.type_key(module, &first) {
                first = k.to_string();
            }
        }
        if rest.is_empty() {
            if let Some(f) = self.modules[module].funcs.get(&first) {
                return Ok(Some(Resolved::Func(f.clone())));
            }
            if self.modules[module].consts.contains_key(&first) {
                return Ok(Some(Resolved::Const(module, first)));
            }
            if let Some(imp) = self.modules[module].imports.get(&first).cloned() {
                if let Some(r) = self.follow_import(imp, &[])? {
                    return Ok(Some(r));
                }
            }
            if let Some(st) = self.structs.get(&first) {
                if st.tuple {
                    return Ok(Some(Resolved::TupleStruct(first)));
                }
            }
            return Ok(None);
        }
        // module-qualified
        if let Some(&child) = self.modules[module].children.get(&first) {
            return self.resolve_in(child, &rest);
        }
        if let Some(imp) = self.modules[module].imports.get(&first).cloned() {
            if let Some(r) = self.follow_import(imp, &rest)? {
                return Ok(Some(r));
            }
        }
        // a dependency crate is named from anywhere (`wj_glob::is_match` inside another dependency)
        if module != 0 && self.dep_crates.contains(&first) {
            if let Some(&root) = self.modules[0].children.get(&first) {
                return self.resolve_in(root, &rest);
            }
        }
        // the program's own library name, from a module of the program (not of a dependency)
        if self.own_crate.as_deref() == Some(first.as_str()) && self.crate_root_module(module) == 0 {
            return self.resolve_in(0, &rest);
        }
        let is_type = self.structs.contains_key(&first)
            || self.enums.contains_key(&first)
            || self.traits.contains_key(&first)
            || self.builtins.has_type(&first);
        if !is_type {
            if let Some(child) = self.load_child_module(module, &first).map_err(Ctl::from)? {
                return self.resolve_in(child, &rest);
            }
        }
        // Type::item
        if rest.len() == 1 {
            let item = rest[0];
            if let Some(en) = self.enums.get(&first) {
                if let Some(idx) = en.variants.iter().position(|v| v.name == item) {
                    return Ok(Some(Resolved::Variant(first, idx)));
                }
            }
            if let Some(f) = self.methods.get(&(first.clone(), item.to_string())) {
                return Ok(Some(Resolved::Func(f.clone())));
            }
            // `Trait::method(x)` style: dispatched at call time
        }
        Ok(None)
    }

    /// Evaluate a path used as a value (`Color::Red`, `i32::MAX`, a function name, a const).
    pub(crate) fn eval_path_value(&mut self, name: &str) -> R {
        let segs: Vec<&str> = name.split("::").collect();
        let module = self.scope.module;
        match self.resolve_in(module, &segs)? {
            Some(Resolved::Func(f)) => Ok(Value::Func(Rc::new(Callable::Named {
                module: f.module,
                name: f.qual.clone(),
            }))),
            Some(Resolved::Const(m, n)) => self.global_value(m, &n),
            Some(Resolved::Variant(en, idx)) => {
                let def = &self.enums[&en];
                match &def.variants[idx].kind {
                    VariantKind::Unit => self.make_variant(&en, idx, vec![]),
                    _ => Ok(Value::Func(Rc::new(Callable::Path(Rc::from(format!("{}::{}", en, def.variants[idx].name)))))),
                }
            }
            Some(Resolved::TupleStruct(n)) => Ok(Value::Func(Rc::new(Callable::Path(Rc::from(n.as_str()))))),
            Some(Resolved::Builtin(p)) => {
                if let Some(v) = self.builtins.constant(&p) {
                    return Ok(v);
                }
                Ok(Value::Func(Rc::new(Callable::Path(Rc::from(p.as_str())))))
            }
            None => {
                if let Some(v) = self.builtins.constant(name) {
                    return Ok(v);
                }
                if self.builtins.has_function(name) || self.is_crate_fn(name) {
                    return Ok(Value::Func(Rc::new(Callable::Path(Rc::from(name)))));
                }
                if let Some(p) = self.std_import_member(name, false) {
                    if let Some(v) = self.builtins.constant(&p) {
                        return Ok(v);
                    }
                    return Ok(Value::Func(Rc::new(Callable::Path(Rc::from(p.as_str())))));
                }
                // method path used as a function value: Type::method for builtin types
                Err(semantic(format!("cannot find value `{}` in this scope", name)))
            }
        }
    }

    /// A bare name that a glob-style `use std::module` makes visible (`sqrt` after `use std::math`).
    fn std_import_member(&self, name: &str, function: bool) -> Option<String> {
        let module = self.scope.module;
        self.modules[module].imports.values().find_map(|imp| match imp {
            Import::Std(p) => {
                let path = format!("{}::{}", p, name);
                let hit = if function { self.builtins.has_function(&path) } else { self.builtins.constant(&path).is_some() || self.builtins.has_function(&path) };
                hit.then_some(path)
            }
            _ => None,
        })
    }

    pub(crate) fn global_value(&mut self, module: usize, name: &str) -> R {
        if let Some(slot) = self.globals.get(&(module, name.to_string())) {
            return Ok(slot.borrow().clone());
        }
        let expr = *self.modules[module].consts.get(name).ok_or_else(|| semantic(format!("unknown constant `{}`", name)))?;
        let ty = self.modules[module].const_types.get(name).copied();
        // evaluate in the defining module's context with a fresh scope
        let saved = std::mem::replace(&mut self.scope, Scope::new(module));
        let r = self.eval(expr);
        self.scope = saved;
        let mut v = r?;
        if let Some(t) = ty {
            v = self.coerce(v, t)?;
        }
        self.globals.insert((module, name.to_string()), Rc::new(std::cell::RefCell::new(v.clone())));
        Ok(v)
    }

    // ------------------------------------------------------------------
    // Calls
    // ------------------------------------------------------------------

    pub(crate) fn eval_call(
        &mut self,
        function: &'static Expression<'static>,
        arguments: &'static [(Option<String>, &'static Expression<'static>)],
        expected: Option<Type>,
    ) -> R {
        if let Expression::Identifier { name, .. } = function {
            if self.lookup_var(name).is_none() {
                // call-site cache: a plain call that resolved to a module function keeps resolving to it
                let site = function as *const Expression<'static> as usize;
                if let Some(f) = self.call_cache.get(&site).cloned() {
                    let args = self.eval_args(arguments, Some(&f), false)?;
                    return self.call_func_g(&f, args, None, &[], expected);
                }
                if let Some(intr) = self.intrinsic_for_call(name) {
                    return self.eval_intrinsic_call(intr, function, arguments);
                }
                if let Some(f) = self.modules[self.scope.module].funcs.get(name.as_str()).cloned() {
                    self.call_cache.insert(site, f);
                }
                return self.call_named(name, arguments, &[], expected);
            }
        }
        if let Expression::FieldAccess { object, field, location } = function {
            // `a.b(args)` parsed as field access + call (e.g. inside match scrutinees)
            if let Expression::Identifier { name, .. } = object {
                if self.lookup_var(name).is_none() && (self.structs.contains_key(name.as_str()) || self.enums.contains_key(name.as_str())) {
                    let path: &'static str = Box::leak(format!("{}::{}", name, field).into_boxed_str());
                    return self.call_named(path, arguments, &[], expected);
                }
            }
            // `(self.layers[i].before)(x)`: a parenthesised field is a call of the closure the field holds (Rust's
            // reading); a field that is not a callable falls through to the method-call reading
            if Self::is_place_expr(object) {
                if let Ok(f @ Value::Func(_)) = self.eval(function) {
                    let args = self.eval_args(arguments, None, false)?;
                    return self.call_value(&f, args);
                }
            }
            return self.eval_method_call(function, object, field.as_str(), None, arguments, location.as_ref());
        }
        let f = self.eval(function)?;
        let args = self.eval_args(arguments, None, false)?;
        self.call_value(&f, args)
    }

    /// Evaluate call arguments; parameters the callee mutates receive `&mut` references.
    pub(crate) fn eval_args(
        &mut self,
        arguments: &'static [(Option<String>, &'static Expression<'static>)],
        callee: Option<&Rc<FuncDef>>,
        receiver_separate: bool,
    ) -> R<Vec<Value>> {
        let mutated = callee.map(|c| self.param_mutation(c));
        let mut out = Vec::with_capacity(arguments.len());
        // `Type::method(obj, ..)`: arg 0 is self (offset 1); `obj.method(..)`: receiver is separate.
        let offset = if receiver_separate {
            0
        } else {
            callee
                .map(|c| if c.params.first().map(|p| p.name == "self").unwrap_or(false) { 1 } else { 0 })
                .unwrap_or(0)
        };
        for (i, (_, a)) in arguments.iter().enumerate() {
            let want_ref = match (&mutated, callee) {
                (Some(m), Some(_)) => {
                    if i < offset {
                        callee.map(|c| self.self_mutation(c)).unwrap_or(false)
                    } else {
                        m.get(i - offset).copied().unwrap_or(false)
                    }
                }
                _ => false,
            };
            if want_ref && Self::is_place_expr(a) && !self.is_const_rooted(self.scope.module, a, &|n| self.lookup_var(n).is_some()) {
                if let Some(p) = self.resolve_place(a)? {
                    out.push(Value::Ref(Box::new(p)));
                    continue;
                }
            }
            out.push(self.eval_raw_for_arg(a)?);
        }
        Ok(out)
    }

    fn eval_raw_for_arg(&mut self, a: &'static Expression<'static>) -> R {
        // explicit `&mut x` keeps its reference; everything else is a plain value
        if let Expression::Unary { op: crate::parser::UnaryOp::MutRef, .. } = a {
            return self.eval_raw(a);
        }
        self.eval_keep_guard(a)
    }

    pub(crate) fn call_named(
        &mut self,
        name: &str,
        arguments: &'static [(Option<String>, &'static Expression<'static>)],
        targs: &[Type],
        expected: Option<Type>,
    ) -> R {
        let module = self.scope.module;
        // fast path: plain function in the current module (hot in recursion)
        if let Some(f) = self.modules[module].funcs.get(name).cloned() {
            let args = self.eval_args(arguments, Some(&f), false)?;
            self.prepare_arg_moves(&f, arguments, 0);
            return self.call_func_g(&f, args, None, targs, expected);
        }
        if matches!(name, "drop" | "mem::drop" | "std::mem::drop") && arguments.len() == 1 && self.lookup_var(name).is_none() {
            return self.explicit_drop(arguments[0].1);
        }
        let mut name = name.to_string();
        // `T::new()` / `T::default()` through a type parameter of the running function
        let mut via_param: Option<Type> = None;
        if let Some((first, rest)) = name.split_once("::") {
            match self.tparam(first) {
                Some(Ok(t)) => {
                    let t = t.clone();
                    name = format!("{}::{}", super::generics::concrete_base(&t), rest);
                    via_param = Some(t);
                }
                Some(Err(())) => {
                    return Err(unsupported(format!(
                        "cannot infer type parameter `{}` for `{}`: pass it explicitly (`f::<Type>(..)`), annotate the binding, or take a value of that type",
                        first, name
                    )))
                }
                None => {}
            }
        }
        if let (Some(t), Some(m)) = (&via_param, name.rsplit("::").next()) {
            if m == "default" && arguments.is_empty() && !name.contains("::default::") {
                let t = t.clone();
                return self.default_for(&t);
            }
        }
        let name = name.as_str();
        let segs: Vec<&str> = name.split("::").collect();
        match self.resolve_in(module, &segs)? {
            Some(Resolved::Func(f)) => {
                let args = self.eval_args(arguments, Some(&f), false)?;
                let offset = usize::from(f.params.first().is_some_and(|p| p.name == "self"));
                self.prepare_arg_moves(&f, arguments, offset);
                self.call_func_g(&f, args, None, targs, expected)
            }
            Some(Resolved::Variant(en, idx)) => {
                let args = self.eval_args(arguments, None, false)?;
                self.note_moves(arguments.iter().map(|(_, e)| *e));
                self.make_variant(&en, idx, args)
            }
            Some(Resolved::TupleStruct(n)) => {
                let args = self.eval_args(arguments, None, false)?;
                self.make_tuple_struct(&n, args)
            }
            Some(Resolved::Builtin(p)) => {
                if self.crate_host.is_some() && self.is_crate_fn(&p) {
                    let args = self.eval_crate_args(&p, arguments)?;
                    return self.call_crate_fn(&p, args); // ADR-0031
                }
                let args = self.eval_args(arguments, None, false)?;
                if p.ends_with("json::parse_string") && self.type_hint.is_none() {
                    self.type_hint = targs.first().cloned().or(expected);
                }
                self.call_builtin_fn(&p, args)
            }
            Some(Resolved::Const(m, n)) => {
                let f = self.global_value(m, &n)?;
                let args = self.eval_args(arguments, None, false)?;
                self.call_value(&f, args)
            }
            None => {
                if self.crate_host.is_some() && self.is_crate_fn(name) {
                    let args = self.eval_crate_args(name, arguments)?;
                    return self.call_crate_fn(name, args); // `strsim::levenshtein(..)` with no `use`
                }
                if self.crate_host.is_some() && segs[0] == "crate" {
                    // `crate::trace_ffi::frame_count()`: a Rust module of this package's own crate
                    let owned: Vec<String> = segs.iter().map(|s| s.to_string()).collect();
                    let path = self.external_path(module, &owned);
                    if self.is_crate_fn(&path) {
                        let args = self.eval_crate_args(&path, arguments)?;
                        return self.call_crate_fn(&path, args);
                    }
                }
                let trait_key = self.trait_of_path(module, &segs);
                if let Some(r) = trait_key.as_deref().and_then(|k| self.call_trait_path(k, &segs, arguments)) {
                    return r;
                }
                let args = self.eval_args(arguments, None, false)?;
                // `Trait::method(x, ..)` / `Type::method(x)` on builtin types: dispatch on first argument
                if segs.len() >= 2 {
                    let method = segs[segs.len() - 1];
                    let ty = segs[segs.len() - 2];
                    if self.builtins.has_function(name) {
                        return self.call_builtin_fn(name, args);
                    }
                    // `i64::from_str_radix(s, 16)`, `u8::try_from(x)`: associated numeric functions come before
                    // first-argument UFCS dispatch (which would treat `s` as the receiver).
                    if let Some(r) = super::builtins::assoc_numeric(self, name, &args) {
                        return r;
                    }
                    if !args.is_empty() && (trait_key.is_some() || self.builtins.has_type(ty)) {
                        let mut args = args;
                        let recv = args.remove(0);
                        if let Some(f) = trait_key.as_deref().and_then(|k| self.trait_method(&recv, k, method)) {
                            return self.call_user_method(&f, recv, None, args);
                        }
                        return self.call_method_value(recv, method, args, None);
                    }
                    if method == "default" && args.is_empty() && (self.structs.contains_key(ty) || self.enums.contains_key(ty)) {
                        // `@derive(Default)` (or a field-wise default) for a user type
                        return self.default_for(&Type::Custom(ty.to_string()));
                    }
                    return Err(unsupported(format!(
                        "cannot resolve `{}`: unknown type or unimplemented std item",
                        name
                    )));
                }
                if self.builtins.has_function(name) {
                    return self.call_builtin_fn(name, args);
                }
                if let Some(p) = self.std_import_member(name, true) {
                    return self.call_builtin_fn(&p, args);
                }
                Err(semantic(format!("cannot find function `{}` in this scope", name)))
            }
        }
    }

    /// `Trait::method(x, ..)` is `x.method(..)`: an implementation that writes `self` changes `x`. `None`: the first
    /// argument is no place, or its type has no such method.
    fn call_trait_path(&mut self, trait_key: &str, segs: &[&str], arguments: &'static [(Option<String>, &'static Expression<'static>)]) -> Option<R> {
        let [.., method] = segs else { return None };
        let ((_, object), rest) = arguments.split_first()?;
        if !Self::is_place_expr(object) {
            return None;
        }
        let place = match self.resolve_place(object) {
            Ok(place) => place?,
            Err(e) => return Some(Err(e)),
        };
        let recv = match place.read().and_then(deref_value) {
            Ok(recv) => recv,
            Err(e) => return Some(Err(e)),
        };
        let f = match self.trait_method(&recv, trait_key, method) {
            Some(f) => f,
            // a user type that does not implement the trait: no fallback to another trait's or an inherent `m` (E0277)
            None if Self::user_type_key(&recv).is_some() && self.trait_methods.contains_key(trait_key) => {
                let ty = Self::user_type_key(&recv).unwrap_or_default();
                let (ty, tr) = (super::type_keys::display_type_name(&ty), super::type_keys::display_type_name(trait_key));
                return Some(Err(semantic(format!("E0277: the trait bound `{ty}: {tr}` is not satisfied (`{tr}::{method}` has no impl for this type)"))));
            }
            None => self.find_user_method(&recv, method)?,
        };
        Some(self.eval_args(rest, Some(&f), true).and_then(|args| {
            self.prepare_arg_moves(&f, rest, 0);
            self.call_user_method(&f, recv, Some(place), args)
        }))
    }

    /// `drop(x)`: a local argument is moved out (its slot emptied) and destructors run.
    fn explicit_drop(&mut self, arg: &'static Expression<'static>) -> R {
        let v = self.eval(arg)?;
        self.note_move(arg);
        if let Expression::Identifier { name, .. } = arg {
            if let Some(slot) = self.lookup_var(name) {
                *slot.borrow_mut() = Value::Unit;
            }
        }
        // `drop(x)` takes ownership: the object dies now even if an alias (an auto-borrowed caller
        // copy) still mentions it; values behind an `Rc` only lose this handle
        self.drop_values(&[v], &[], true)?;
        Ok(Value::Unit)
    }

    fn make_tuple_struct(&mut self, name: &str, args: Vec<Value>) -> R {
        let (fields, copy) = {
            let d = &self.structs[name];
            (d.fields.iter().map(|(n, t)| (*n, t.clone())).collect::<Vec<_>>(), d.copy)
        };
        if fields.len() != args.len() {
            return Err(semantic(format!("`{}` takes {} field(s) but {} supplied", name, fields.len(), args.len())));
        }
        let mut out = Vec::new();
        for ((n, t), a) in fields.iter().zip(args) {
            out.push((Rc::from(*n), self.coerce(a, t)?));
        }
        Ok(self.make_struct(name, out, copy))
    }

    pub(crate) fn call_builtin_fn(&mut self, path: &str, args: Vec<Value>) -> R {
        let args = self.in_program_cwd(path, args);
        if self.crate_host.is_some() && self.is_crate_fn(path) {
            return self.call_crate_fn(path, args); // ADR-0031: a surfaced Rust crate function
        }
        if self.caps.is_some() {
            self.cap_gate(path, &args)?;
        }
        let mut found = None;
        if self.port.is_some() {
            // a registered function carries its routing answer; a path nothing is registered for is decided by its name
            let routed = match self.builtins.function_routed(path) {
                Some((f, routed)) => {
                    found = Some(f);
                    routed
                }
                None => super::effect_port::routed(path),
            };
            if routed {
                return self.port_call(path, args);
            }
        }
        self.call_builtin_with(path, args, found)
    }

    /// The builtin itself, after the capability gate and the effect port.
    pub(crate) fn call_builtin_live(&mut self, path: &str, args: Vec<Value>) -> R {
        self.call_builtin_with(path, args, None)
    }

    fn call_builtin_with(&mut self, path: &str, args: Vec<Value>, found: Option<super::builtins::FnImpl>) -> R {
        if let Some(r) = super::builtins::assoc_numeric(self, path, &args) {
            return r;
        }
        let f = found.or_else(|| self.builtins.function(path));
        match f {
            Some(f) => f(self, args),
            None => Err(unsupported(format!("`{}` is not implemented by the interpreter", path))),
        }
    }

    /// Call any function value with already-evaluated arguments.
    pub(crate) fn call_value(&mut self, f: &Value, args: Vec<Value>) -> R {
        match deref_value(f.clone())? {
            Value::Func(c) => self.call_callable(&c, args),
            other => Err(semantic(format!("`{}` is not callable", other.type_name()))),
        }
    }

    /// `call_value` for one argument: a compiled closure is called without allocating an argument vector.
    pub(crate) fn call_value1(&mut self, f: &Value, x: Value) -> R {
        if let Value::Func(c) = f {
            let mut one = [x];
            if let Some(r) = self.call_compiled_closure(c, &mut one) {
                // a compiled call took the argument (left `Unit`): nothing to drop
                std::mem::forget(one);
                return r;
            }
            let [x] = one; // declined before it took the argument
            return self.call_callable(c, vec![x]);
        }
        self.call_value(f, vec![x])
    }

    pub(crate) fn call_callable(&mut self, c: &Rc<Callable>, mut args: Vec<Value>) -> R {
        match &**c {
            Callable::Closure { params, body, env, module, self_ty, tparams, bound_trait } => {
                if let Some(r) = self.call_compiled_closure(c, &mut args) {
                    return r;
                }
                self.depth_check()?;
                let mut scope = Scope::new(*module);
                scope.vars = env.clone();
                scope.self_ty = self_ty.clone();
                scope.tparams = tparams.clone();
                scope.bound_trait = bound_trait.clone();
                scope.ret_ty = None;
                let nenv = scope.vars.len();
                let saved = std::mem::replace(&mut self.scope, scope);
                self.frames.push(saved);
                self.depth += 1;
                // closures called with a single tuple for multiple params (e.g. fold on pairs) are not auto-splatted
                for (i, p) in params.iter().enumerate() {
                    let a = if i < args.len() { std::mem::replace(&mut args[i], Value::Unit) } else { Value::Unit };
                    self.bind_closure_param(p.as_str(), a);
                }
                let r = self.eval(body);
                let r = match r {
                    Err(Ctl::Return(v)) => Ok(v),
                    other => other,
                };
                let r = self.exit_scope_vars(nenv, r);
                self.depth -= 1;
                self.scope = self.frames.pop().expect("frame stack");
                r
            }
            Callable::Named { module, name } => {
                let segs: Vec<&str> = name.split("::").collect();
                let r = self.resolve_in(*module, &segs)?;
                match r {
                    Some(Resolved::Func(f)) => self.call_func(&f, args, None),
                    _ => {
                        if let Some((t, m)) = name.rsplit_once("::") {
                            if let Some(f) = self.methods.get(&(t.to_string(), m.to_string())).cloned() {
                                return self.call_func(&f, args, None);
                            }
                        }
                        Err(semantic(format!("cannot resolve function `{}`", name)))
                    }
                }
            }
            Callable::Deferred { .. } => Err(semantic("a future is not callable; `.await` it")),
            Callable::Thunk { func, args } => {
                let (f, a) = (func.clone(), args.clone());
                let r = self.call_value(&f, a)?;
                self.await_value(r)
            }
            Callable::Path(p) => {
                let p = p.to_string();
                if let Some((en, var)) = p.rsplit_once("::") {
                    if let Some(def) = self.enums.get(en) {
                        if let Some(idx) = def.variants.iter().position(|v| v.name == var) {
                            return self.make_variant(en, idx, args);
                        }
                    }
                }
                if self.structs.get(&p).map(|s| s.tuple).unwrap_or(false) {
                    return self.make_tuple_struct(&p, args);
                }
                self.call_builtin_fn(&p, args)
            }
        }
    }

    fn bind_closure_param(&mut self, p: &'static str, a: Value) {
        let p = p.split(':').next().unwrap_or(p).trim().trim_start_matches('&').trim();
        let p = p.strip_prefix("mut ").unwrap_or(p).trim();
        if p.starts_with('(') {
            let names: Vec<&'static str> = p
                .trim_matches(|c| c == '(' || c == ')')
                .split(',')
                .map(|s| s.trim().trim_start_matches('&').trim())
                .filter(|s| !s.is_empty())
                .collect();
            if let Value::Tuple(items) = &a {
                for (n, v) in names.iter().zip(items.iter()) {
                    self.define(n, v.clone());
                }
                return;
            }
            for n in names {
                self.define(n, a.clone());
            }
            return;
        }
        self.define(p, a);
    }

    /// Is there room for `bytes` more of the interpreter's stack (and a few calls) before
    /// `depth_check` would refuse a call? Machine code that stands for calls asks first.
    pub(crate) fn stack_room(&self, bytes: usize) -> bool {
        match self.stack_guard {
            Some((base, budget)) => {
                let here = 0u8;
                base.saturating_sub(&here as *const u8 as usize) + bytes <= budget
            }
            None => self.depth + 64 <= self.max_depth,
        }
    }

    /// The gate every call passes (both engines): the stack bound and the cooperative stop (`poll_stop`).
    pub(crate) fn depth_check(&mut self) -> R<()> {
        self.poll_stop()?;
        let over_stack = match self.stack_guard {
            Some((base, budget)) => {
                let here = 0u8;
                base.saturating_sub(&here as *const u8 as usize) > budget
            }
            None => self.depth > self.max_depth,
        };
        if over_stack {
            return Err(super::error::panic_ctl("stack overflow: recursion too deep for the interpreter stack"));
        }
        Ok(())
    }

    pub(crate) fn call_func(&mut self, f: &Rc<FuncDef>, args: Vec<Value>, self_val: Option<Value>) -> R {
        self.call_func_g(f, args, self_val, &[], None)
    }

    /// `call_func` with explicit type arguments and the expected result type (generic dispatch).
    pub(crate) fn call_func_g(
        &mut self,
        f: &Rc<FuncDef>,
        args: Vec<Value>,
        self_val: Option<Value>,
        targs: &[Type],
        expected: Option<Type>,
    ) -> R {
        if f.is_async {
            // Rust semantics: calling an async fn does nothing until the future is awaited
            return Ok(Value::Func(Rc::new(Callable::Deferred { func: f.clone(), args, self_val, targs: targs.to_vec(), expected })));
        }
        self.call_func_run(f, args, self_val, targs, expected)
    }

    /// `.await`: run a deferred async call to completion; any other value is already a result.
    pub(crate) fn await_value(&mut self, v: Value) -> R {
        if let Some(r) = super::builtins::thread::wait_if_task(self, &v) {
            return r;
        }
        match &v {
            Value::Func(c) => match &**c {
                Callable::Deferred { func, args, self_val, targs, expected } => {
                    let r = self.call_func_run(func, args.clone(), self_val.clone(), targs, expected.clone())?;
                    self.await_value(r)
                }
                _ => Ok(v),
            },
            _ => Ok(v),
        }
    }

    fn call_func_run(
        &mut self,
        f: &Rc<FuncDef>,
        args: Vec<Value>,
        self_val: Option<Value>,
        targs: &[Type],
        expected: Option<Type>,
    ) -> R {
        let picked;
        let f = match (f.name == "from", args.first()) {
            (true, Some(a)) => match self.pick_from(f, a) {
                Some(p) => {
                    picked = p;
                    &picked
                }
                None => f,
            },
            _ => f,
        };
        if f.is_extern {
            // an extern nothing serves traps here, at the call, whatever route reached it (direct call, closure, fn value,
            // method, task, initializer): the same predicate the load preflight warns by, decided before any capability
            // gate, because there is nothing to gate when nothing would run
            if !self.extern_served(&f.name, super::host_bridge::ExternSig::of_def(f).as_ref()) {
                return Err(super::preflight::unserved_extern(&f.name, None).into());
            }
            // a package's own `ffi` code, served by the crate host (docs/design/interp-package-rust-half.md)
            if let Some(path) = self.crate_host.as_ref().and_then(|h| h.extern_path(&f.name)) {
                return self.call_crate_fn(&path, args);
            }
            if !self.has_host_fn(&f.name) {
                return self.call_c_library(f, args);
            }
            return self.call_host(&f.name, args); // ADR-0023 host bridge (unsupported when none is loaded)
        }
        if self.hot.is_some() {
            self.hot_safe_point(); // ADR-0024: edits land between calls; this call keeps the body it resolved
        }
        if self.engine_resolved && targs.is_empty() && Self::compiled_call_ok(f, &self_val) {
            if let Some(c) = self.compiled_for(f) {
                return self.run_compiled(f, &c, args, self_val);
            }
        }
        self.call_func_walk(f, args, self_val, targs, expected)
    }

    /// The tree walker's call (also the resolved engine's fallback when a compiled call deopts).
    pub(crate) fn call_func_walk(&mut self, f: &Rc<FuncDef>, args: Vec<Value>, self_val: Option<Value>, targs: &[Type], expected: Option<Type>) -> R {
        self.fallback.walkercall += self.engine_resolved as u64;
        if f.decorators.iter().any(|d| d.name == "durable") {
            return self.call_durable(f, args, self_val, targs, expected); // journaled steps (ADR-0021 E4), tree-walked
        }
        self.call_func_body(f, args, self_val, targs, expected)
    }

    /// The walker's call proper (a durable function's body runs through here, inside its journal).
    pub(crate) fn call_func_body(
        &mut self,
        f: &Rc<FuncDef>,
        mut args: Vec<Value>,
        self_val: Option<Value>,
        targs: &[Type],
        expected: Option<Type>,
    ) -> R {
        self.depth_check()?;
        self.backtrace.push((f.qual.clone(), self.cur));
        let mut scope = Scope::new(f.module);
        scope.vars = self.vec_pool.pop().unwrap_or_default();
        scope.self_ty = f.self_ty.clone();
        scope.bound_trait = f.bound_trait.clone();
        scope.ret_ty = f.ret;
        if !f.type_params.is_empty() {
            let exp = match (f.ret, &expected) {
                (Some(r), Some(e)) => Some((r, e)),
                _ => None,
            };
            scope.tparams = self.initial_bindings(&f.type_params, targs, exp);
        }
        let saved = std::mem::replace(&mut self.scope, scope);
        self.frames.push(saved);
        self.depth += 1;

        let has_self = f.params.first().map(|p| p.name == "self").unwrap_or(false);
        let mut it = args.drain(..);
        if !has_self {
            if let Some(v) = self_val {
                self.define("self", v);
            }
        } else {
            let sv = match self_val {
                Some(v) => Some(v),
                None => it.next(),
            };
            if let Some(v) = sv {
                self.define("self", v);
            }
        }
        let first_param_var = self.scope.vars.len();
        let mut bind_err: Option<Ctl> = None;
        for p in f.params.iter().filter(|p| p.name != "self") {
            let a = it.next().unwrap_or(Value::Unit);
            self.bind_from_arg(&p.type_, &a);
            let a = match &a {
                Value::Ref(_) => a,
                _ => match self.coerce(a, &p.type_) {
                    Ok(v) => v,
                    Err(e) => {
                        bind_err = Some(e);
                        break;
                    }
                },
            };
            match &p.pattern {
                Some(pat) if !matches!(pat, Pattern::Identifier(_)) => {
                    let mut binds = Vec::new();
                    if self.match_pattern(pat, &a, None, false, &mut binds) {
                        for (n, v) in binds {
                            self.define(n, v);
                        }
                    }
                }
                _ => self.define(p.name.as_str(), a),
            }
        }
        drop(it);
        self.bind_links(f, first_param_var);

        // `@requires` / `@ensures`: preconditions now, entry snapshot for the postconditions
        let contracts = Self::has_contracts(f);
        let mut entry = Vec::new();
        let bind_err = match bind_err {
            None if contracts => match self.check_requires(f) {
                Ok(()) => {
                    entry = self.snapshot_for_ensures(f);
                    None
                }
                Err(e) => Some(e),
            },
            other => other,
        };

        let r = match bind_err {
            Some(e) => Err(e),
            None => {
                self.expect_tail_type(f);
                self.exec_stmts(f.body)
            }
        };
        let r = self.run_defers(r);
        let r = match r {
            Err(Ctl::Return(v)) => Ok(v),
            Err(Ctl::Break(_)) | Err(Ctl::Continue(_)) => Err(semantic("`break`/`continue` outside of a loop")),
            other => other,
        };
        // every exit path (`return`, `?`, the tail value) arrives here as one outcome: check `@ensures` once
        let r = match r {
            Ok(v) if contracts => match self.check_ensures(f, entry, &v) {
                Ok(()) => Ok(v),
                Err(e) => Err(e),
            },
            other => other,
        };
        if let Ok(v) = &r {
            self.note_main_err(&f.name, v, |it| it.walker_locals());
        }
        let r = match r {
            Ok(v) => match f.ret {
                None => Ok(Value::Unit),
                Some(t) => deref_value(v).and_then(|v| self.coerce(v, t)),
            },
            Err(Ctl::Err(mut e)) => {
                self.attach_walker_locals(&mut e);
                Err(Ctl::Err(Box::new(self.annotate(*e))))
            }
            other => other,
        };
        let r = self.exit_scope_vars(0, r);
        self.depth -= 1;
        let done = std::mem::replace(&mut self.scope, self.frames.pop().expect("frame stack"));
        self.recycle_vars(done.vars);
        self.backtrace.pop();
        r
    }

    // ------------------------------------------------------------------
    // Methods
    // ------------------------------------------------------------------

    pub(crate) fn eval_method_call(
        &mut self,
        whole: &'static Expression<'static>,
        object: &'static Expression<'static>,
        method: &'static str,
        type_args: Option<&'static Vec<Type>>,
        arguments: &'static [(Option<String>, &'static Expression<'static>)],
        loc: Option<&'static Location>,
    ) -> R {
        let _ = whole;
        // match-scrutinee parser quirk: `x.parse::<T>()` arrives as MethodCall{ FieldAccess(x, parse), method: "" }
        if method.is_empty() {
            match object {
                Expression::FieldAccess { object: inner, field, .. } => {
                    return self.eval_method_call(whole, inner, field.as_str(), type_args, arguments, loc);
                }
                Expression::Identifier { name, .. } => {
                    // `f::<T>(args)` is a plain call with a turbofish
                    self.mark(loc);
                    self.type_hint = type_args.and_then(|t| t.first().cloned());
                    let targs: &[Type] = type_args.map(|v| v.as_slice()).unwrap_or(&[]);
                    let expected = self.take_expected(whole);
                    return self.call_named(name.as_str(), arguments, targs, expected);
                }
                _ => {}
            }
        }
        // legacy `Enum.Variant(args)` / `Type.assoc(args)` spelling
        if let Expression::Identifier { name, .. } = object {
            if self.lookup_var(name).is_none() && (self.enums.contains_key(name.as_str()) || self.structs.contains_key(name.as_str())) {
                let path = format!("{}::{}", name, method);
                self.mark(loc);
                return self.call_named(&path, arguments, &[], None);
            }
        }
        // legacy `module.func(args)` on an imported std module (`fs.exists(p)`, `time.now_millis()`)
        if let Expression::Identifier { name, .. } = object {
            if self.lookup_var(name).is_none() {
                let module = self.scope.module;
                if let Some(Import::Std(p)) = self.modules[module].imports.get(name.as_str()).cloned() {
                    let path = format!("{}::{}", p, method);
                    if self.builtins.has_function(&path) {
                        let args = self.eval_args(arguments, None, false)?;
                        self.mark(loc);
                        if path.ends_with("json::parse_string") {
                            let expected = self.take_expected(whole);
                            self.type_hint = type_args.and_then(|t| t.first().cloned()).or(expected);
                        }
                        return self.call_builtin_fn(&path, args);
                    }
                    // a std module function the interpreter lacks stops here, like `module::f()` does (never a
                    // lookup on a function value that reads as a user mistake)
                    let lower = |s: &str| s.chars().next().is_some_and(|c| c.is_ascii_lowercase());
                    if lower(p.rsplit("::").next().unwrap_or("")) && lower(method) && !self.builtins.constant(&path).is_some() {
                        return Err(unsupported(format!("`std::{}` is not implemented by the interpreter", path)));
                    }
                }
            }
        }
        // `Type.method` on a type name used like a path (e.g. `Self.new()`) is not valid; ignore.
        let place = if Self::is_place_expr(object) { self.resolve_place(object)? } else { None };
        let recv = match &place {
            Some(p) => p.read()?,
            None => self.eval_raw(object)?,
        };
        let place = match (&place, &recv) {
            (None, Value::Ref(p)) => Some(self.chase(*p.clone())?),
            _ => place,
        };
        if method == "clone" && matches!(recv, Value::Rc(_)) {
            return Ok(recv); // Rc::clone: another handle to the same allocation
        }
        let recv = deref_value(recv)?;
        if method == crate::parser::optional_chain::OPT_CHAIN && matches!(&recv, Value::Enum(e) if &*e.ty == "Result") {
            return self.result_member_chain(recv, arguments, loc);
        }
        // which user method (if any) will run? decides argument ref-ness
        let user = self.find_method_in_scope(whole, &recv, method)?;
        let args = self.eval_args(arguments, user.as_ref(), true)?;
        self.mark(loc);
        self.type_hint = type_args.and_then(|t| t.first().cloned());
        if method == "into" && self.type_hint.is_none() {
            // `let e: AppErr = x.into()`: the declared type picks the `From` impl
            self.type_hint = self.take_expected(whole);
        }
        if let Some(f) = user {
            self.prepare_arg_moves(&f, arguments, 0);
            return self.call_user_method(&f, recv, place, args);
        }
        let r = self.call_builtin_method(recv, place, method, args)?;
        if matches!(method, "push" | "push_back" | "push_front" | "insert" | "send" | "try_send") {
            self.note_moves(arguments.iter().map(|(_, e)| *e));
        }
        Ok(r)
    }

    /// `items(n)?.len()` reads as optional chaining (`?.`), but on a `Result` it is `?` followed by `.len()`, as the
    /// compiled build treats it: `Ok(v)` continues with `v.len()` (not lifted into an option), `Err(e)` returns it.
    fn result_member_chain(
        &mut self,
        recv: Value,
        arguments: &'static [(Option<String>, &'static Expression<'static>)],
        loc: Option<&'static Location>,
    ) -> R {
        let args = self.eval_args(arguments, None, true)?;
        self.mark(loc);
        let payload = self.eval_try(recv)?;
        match args.into_iter().next() {
            Some(Value::Func(c)) => self.call_callable(&c, vec![payload]),
            _ => Err(semantic("`?.` without a member")),
        }
    }

    /// The key of the user type of `recv` (`None` for builtin values).
    fn user_type_key(recv: &Value) -> Option<String> {
        match recv {
            Value::Struct(s) if &*s.name != "__Entry" => Some(s.name.to_string()),
            Value::Enum(e) if !matches!(&*e.ty, "Option" | "Result" | "Ordering") => Some(e.ty.to_string()),
            _ => None,
        }
    }

    pub(crate) fn find_user_method(&self, recv: &Value, method: &str) -> Option<Rc<FuncDef>> {
        let key = (Self::user_type_key(recv)?, method.to_string());
        if !self.extensions.keys.is_empty() && self.extensions.keys.contains(&key) {
            return self.visible_extension(&key).ok().flatten();
        }
        self.methods.get(&key).cloned()
    }

    /// The method `recv.method(..)` calls: inside a trait's default method, `self.m()` for an `m` that trait or one of its
    /// supertraits (transitively) declares is that trait's `m` (Rust: `Self: Trait` implies `Self: Super`, and no other
    /// trait is a bound); otherwise the type's method. Two supertraits that both declare `m` make the call ambiguous
    /// (E0034). (A call two traits in scope both answer outside a default method never gets here: the resolver's
    /// WJ0214/E0034 stops the program at load, the same check `wj check` runs.)
    fn find_method_in_scope(&self, whole: &'static Expression<'static>, recv: &Value, method: &str) -> Result<Option<Rc<FuncDef>>, Ctl> {
        let ty = Self::user_type_key(recv);
        if let (Some(ty), Some(tr)) = (&ty, &self.scope.bound_trait) {
            if self.scope.self_ty.as_deref() == Some(ty.as_str()) {
                match self.declaring_traits(tr, method).as_slice() {
                    [] => {}
                    [one] => return Ok(self.methods.get(&(ty.clone(), format!("{one}::{method}"))).cloned().or_else(|| self.find_user_method(recv, method))),
                    many => {
                        let names: Vec<String> = many.iter().map(|t| format!("`{}`", super::type_keys::display_type_name(t))).collect();
                        return Err(semantic(format!(
                            "E0034: multiple applicable items in scope: `{method}` is declared by the supertraits {} of `{}`; call the one you mean, `Trait::{method}(self)`",
                            names.join(" and "),
                            super::type_keys::display_type_name(tr)
                        )));
                    }
                }
            }
        }
        let Some(ty) = ty else { return Ok(None) };
        if !self.open_trait_calls.is_empty() {
            if let Some(traits) = self.open_trait_calls.get(&(whole as *const Expression<'static> as usize)) {
                self.check_open_trait_call(&ty, traits, method)?;
            }
        }
        let key = (ty, method.to_string());
        if !self.extensions.keys.is_empty() && self.extensions.keys.contains(&key) {
            // the load refuses every such call whose receiver's type the declarations fix; this is the rest (WJ0223)
            let ty = super::type_keys::display_type_name(&key.0);
            return self.visible_extension(&key).map_err(|packages| {
                semantic(format!(
                    "{} (WJ0223)",
                    crate::resolve::ambiguous_extension_message(ty, method, &packages)
                ))
            });
        }
        Ok(self.find_user_method(recv, method))
    }

    /// E0034 for `x.m()` whose receiver's type only the running program knows (`open_trait_calls`): the type has no
    /// inherent `m` and implements two or more of the traits in scope that declare it.
    fn check_open_trait_call(&self, ty: &str, traits: &[(String, String)], method: &str) -> Result<(), Ctl> {
        let providing: Vec<&(String, String)> = traits.iter().filter(|(t, _)| self.methods.contains_key(&(ty.to_string(), format!("{t}::{method}")))).collect();
        if providing.len() < 2 {
            return Ok(());
        }
        // an inherent `m` is registered under the plain name only; a trait's is also under its trait-qualified name
        if let Some(plain) = self.methods.get(&(ty.to_string(), method.to_string())) {
            let of_a_trait = self.declared_traits.iter().any(|(t, tr)| {
                t == ty && self.methods.get(&(ty.to_string(), format!("{tr}::{method}"))).is_some_and(|q| Rc::ptr_eq(q, plain))
            });
            if !of_a_trait {
                return Ok(());
            }
        }
        let names: Vec<String> = providing.iter().map(|(_, path)| format!("`{path}`")).collect();
        Err(semantic(format!(
            "E0034: multiple applicable items in scope: `{}::{method}` is provided by the traits {} (WJ0214); call the trait you mean, `Trait::{method}(x)`",
            super::type_keys::display_type_name(ty),
            names.join(" and ")
        )))
    }

    /// The traits, among `tr` and its supertraits (transitively, each keyed as its declaration is), that declare `method`:
    /// `tr` alone when it declares it itself; otherwise every supertrait that does, nearest first (more than one is
    /// Rust's E0034: all of a bound's supertraits are candidates).
    fn declaring_traits(&self, tr: &str, method: &str) -> Vec<String> {
        let declares = |key: &str| self.trait_methods.get(key).is_some_and(|(_, ms)| ms.iter().any(|m| m.name == method));
        if declares(tr) {
            return vec![tr.to_string()];
        }
        let (mut seen, mut queue, mut found) = (HashSet::from([tr.to_string()]), VecDeque::from([tr.to_string()]), Vec::new());
        while let Some(key) = queue.pop_front() {
            let (Some(def), Some((module, _))) = (self.traits.get(&key), self.trait_methods.get(&key)) else { continue };
            for sup in &def.supertraits {
                // a supertrait is written in the trait's module: its `use`s, `as` names and paths
                let sk = self.trait_key(*module, &super::register::base_type_name(sup));
                if !seen.insert(sk.clone()) {
                    continue;
                }
                if declares(&sk) {
                    found.push(sk.clone());
                }
                queue.push_back(sk);
            }
        }
        found
    }

    /// The method `method` of trait `trait_key` that the type of `recv` has (its own or the trait's default): what
    /// `Trait::method(x)` calls when the type has a same-named method of another trait or of its own.
    fn trait_method(&self, recv: &Value, trait_key: &str, method: &str) -> Option<Rc<FuncDef>> {
        self.methods.get(&(Self::user_type_key(recv)?, format!("{trait_key}::{method}"))).cloned()
    }

    /// The key of the trait named by everything before the last segment of `segs` (`Port` in `Port::play`,
    /// `ports::Port` in `ports::Port::play`, a renamed import), when that is a trait.
    pub(crate) fn trait_of_path(&self, module: usize, segs: &[&str]) -> Option<String> {
        let [prefix @ .., _] = segs else { return None };
        if prefix.is_empty() || self.traits.is_empty() {
            return None;
        }
        let key = self.trait_key(module, &prefix.join("::"));
        self.traits.contains_key(&key).then_some(key)
    }

    pub(crate) fn call_user_method(&mut self, f: &Rc<FuncDef>, recv: Value, place: Option<Place>, args: Vec<Value>) -> R {
        let has_self = f.params.first().map(|p| p.name == "self").unwrap_or(false);
        if !has_self {
            // `fn render() -> T` written without `self` but called on an instance: the body may
            // still mention `self` (implicit receiver), so bind it. A body that writes `self.x` changes
            // the receiver, as the compiled `&mut self` does: it gets the receiver's place.
            // (test-only mutant `implicitself`, debug builds: the receiver by value again)
            let by_value = cfg!(debug_assertions) && self.jit_mutant.as_deref() == Some("implicitself");
            let self_val = match place {
                Some(p) if self.self_mutation(f) && !by_value => {
                    drop(recv);
                    Value::Ref(Box::new(p))
                }
                _ => recv,
            };
            return self.call_func(f, args, Some(self_val));
        }
        let self_val = if place.is_some() && self.self_mutation(f) {
            // release our clone of the receiver so in-place mutation stays copy-free
            drop(recv);
            Value::Ref(Box::new(place.unwrap()))
        } else {
            recv
        };
        self.call_func(f, args, Some(self_val))
    }

    /// Call a method on an already-evaluated receiver (no place available).
    pub(crate) fn call_method_value(&mut self, recv: Value, method: &str, args: Vec<Value>, place: Option<Place>) -> R {
        let recv = deref_value(recv)?;
        if let Some(f) = self.find_user_method(&recv, method) {
            return self.call_user_method(&f, recv, place, args);
        }
        self.call_builtin_method(recv, place, method, args)
    }

    pub(crate) fn call_builtin_method(
        &mut self,
        recv: Value,
        place: Option<Place>,
        method: &str,
        args: Vec<Value>,
    ) -> R {
        if let Value::Int(n, super::int::IntTy::U128) = &recv {
            if let Some(r) = super::u128ops::method(method, *n, &args) {
                return r;
            }
        }
        if let Value::Native(n) = &recv {
            if self.crate_host.is_some() {
                if let Some(path) = self.crate_method_path(&recv, method) {
                    // a method of an opaque crate value (ADR-0031): the receiver is the first argument
                    let mut all = Vec::with_capacity(args.len() + 1);
                    all.push(recv.clone());
                    all.extend(args);
                    return self.call_crate_fn(&path, all);
                }
            }
            if let Some(f) = self.builtins.native_method(n.type_name(), method) {
                return f(self, &recv, args);
            }
        }
        if let Value::Struct(sv) = &recv {
            // builtin structs (`regex::Match`, `url::Url`...) keep their methods in the native table
            if let Some(f) = self.builtins.native_method(&sv.name, method) {
                return f(self, &recv, args);
            }
        }
        let kind = Kind::of(&recv);
        let imp = self.builtins.method(kind, method);
        self.run_builtin_method(imp, kind, recv, place, method, args)
    }

    /// Does `call_builtin_method` dispatch `recv` by its kind alone (so the implementation found for
    /// a kind can be reused for every receiver of that kind)?
    pub(crate) fn builtin_by_kind(recv: &Value) -> bool {
        !matches!(recv, Value::Int(_, super::int::IntTy::U128) | Value::Native(_) | Value::Struct(_))
    }

    /// The second half of `call_builtin_method`: run `imp`, the registry's method `method` for `kind`.
    pub(crate) fn run_builtin_method(
        &mut self,
        imp: Option<MethodImpl>,
        kind: Kind,
        recv: Value,
        place: Option<Place>,
        method: &str,
        args: Vec<Value>,
    ) -> R {
        match imp {
            Some(MethodImpl::Pure(f)) => f(self, &recv, args),
            Some(MethodImpl::Mut(f)) => {
                // the receiver was read (cloned) from `place`; release that handle so the take
                // below leaves the value uniquely owned and mutation stays O(1)
                let place = match place {
                    Some(p) => {
                        drop(recv);
                        p
                    }
                    None => Place::temp(recv),
                };
                let mut v = place.take()?;
                let before = if self.drop_types.is_empty() { None } else { Some(v.clone()) };
                let r = f(self, &mut v, args);
                place.write(v)?;
                // elements a mutating builtin discarded (`clear`, `truncate`, `remove`, overwritten map
                // entries...) are dropped now; what it returns stays alive
                if let (Some(before), Ok(res)) = (before, &r) {
                    let keep = res.clone();
                    self.drop_unreachable(&[before], &[&keep])?;
                }
                r
            }
            Some(MethodImpl::Place(f)) => {
                let place = place.unwrap_or_else(|| Place::temp(recv.clone()));
                f(self, place, args)
            }
            None => {
                // user trait impl on a builtin type (e.g. `impl Describe for i32`)
                let tn = recv.type_name();
                let mut alt = vec![tn.clone(), kind.type_alias().to_string()];
                if matches!(recv, Value::Int(_, super::int::IntTy::Lit)) {
                    alt.extend(["i32", "u32", "u64", "usize", "u8", "i16", "u16", "i8", "isize", "i128", "u128"].map(String::from));
                }
                for t in alt {
                    if let Some(f) = self.methods.get(&(t, method.to_string())).cloned() {
                        return self.call_user_method(&f, recv, place, args);
                    }
                }
                Err(semantic(format!("no method named `{}` found for value of type `{}`", method, recv.type_name())))
            }
        }
    }

    // ------------------------------------------------------------------
    // Mutation analysis (inferred &mut parameters)
    // ------------------------------------------------------------------

    pub(crate) fn param_mutation(&mut self, f: &Rc<FuncDef>) -> Rc<Vec<bool>> {
        analysis::solve(self, f).0
    }

    pub(crate) fn self_mutation(&mut self, f: &Rc<FuncDef>) -> bool {
        analysis::solve(self, f).1
    }
}

