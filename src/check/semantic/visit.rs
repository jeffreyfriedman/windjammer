//! A small pre-order AST visitor (items, statements, expressions, patterns, types) used by the semantic checks.
//!
//! `walk_items` reaches every position the compiled build emits from: function bodies, decorator arguments (contracts,
//! `@test(..)`, field and impl attributes), top-level macros, constant and static values, and every type and
//! type-shaped path (alias targets, fields, parameters, returns, bounds, casts, turbofish, `let` annotations, struct
//! literal and variant pattern names). Its matches over `Item`, `Type`, `Statement` and `Expression` name every
//! variant, so a new AST shape does not compile until it is walked: a check built on it cannot be bypassed by syntax
//! it never sees.

use crate::parser::ast::core::{Decorator, FunctionDecl, Item, Parameter};
use crate::parser::ast::types::{Type, TypeParam};
use crate::parser::{EnumPatternBinding, EnumVariantData, Expression, Pattern, Statement};
use crate::source_map::Location;

pub trait Visitor {
    fn stmt(&mut self, _s: &Statement<'_>) {}
    fn expr(&mut self, _e: &Expression<'_>) {}
    /// Called for every pattern node, including nested ones.
    fn pattern(&mut self, _p: &Pattern<'_>) {}
    fn closure(&mut self, _params: &[String]) {}
    /// Entering / leaving a macro or interpolation whose arguments carry foreign locations.
    fn macro_enter(&mut self, _e: &Expression<'_>) {}
    fn macro_exit(&mut self) {}
    /// Entering / leaving a block (a function body, a branch, a loop body, a block expression): the scope of what the
    /// block declares (`use` inside a function).
    fn block_enter(&mut self, _stmts: &[&Statement<'_>]) {}
    fn block_exit(&mut self) {}
    /// Entering / leaving what a closure, a match or select arm or a `for` loop binds (`closure`, `pattern`): the names
    /// are known in between, and nowhere after.
    fn bindings_enter(&mut self) {}
    fn bindings_exit(&mut self) {}
    /// A path written where a type is (`std::fs::File`, `T`, `Vec`), one per name a type mentions (generic arguments
    /// and bounds included); `loc` is the nearest location the AST keeps for it.
    fn type_path(&mut self, _path: &str, _loc: &Option<Location>) {}
    /// A module-level `use` (`walk_items`); a block's `use` is a statement.
    fn use_item(&mut self, _path: &[String], _alias: &Option<String>, _loc: &Option<Location>) {}
    /// Entering / leaving the items of `mod <name> { .. }`.
    fn module_enter(&mut self, _name: &str) {}
    fn module_exit(&mut self) {}
    /// Entering / leaving a function, a method or a trait method's default body: its decorators, signature and body
    /// are walked in between, so a parameter is in scope in its contracts.
    fn function_enter(&mut self, _params: &[Parameter<'_>]) {}
    fn function_exit(&mut self) {}
}

/// Every item, in source order, with everything it holds (see the module doc).
pub fn walk_items<V: Visitor>(v: &mut V, items: &[Item<'_>]) {
    for item in items {
        walk_item(v, item);
    }
}

pub fn walk_item<V: Visitor>(v: &mut V, item: &Item<'_>) {
    match item {
        Item::Function { decl, location } => walk_function(v, decl, location),
        Item::Struct { decl, location } => {
            walk_decorators(v, &decl.decorators);
            walk_generics(v, &decl.type_params, &decl.where_clause, location);
            for f in &decl.fields {
                walk_decorators(v, &f.decorators);
                walk_type(v, &f.field_type, location);
            }
            for t in decl.tuple_fields.iter().flatten() {
                walk_type(v, t, location);
            }
        }
        Item::Enum { decl, location } => {
            walk_generics(v, &decl.type_params, &[], location);
            for variant in &decl.variants {
                match &variant.data {
                    EnumVariantData::Unit => {}
                    EnumVariantData::Tuple(ts) => ts.iter().for_each(|t| walk_type(v, t, location)),
                    EnumVariantData::Struct(fs) => fs.iter().for_each(|(_, t)| walk_type(v, t, location)),
                }
            }
        }
        Item::Trait { decl, location } => {
            walk_decorators(v, &decl.decorators);
            decl.supertraits.iter().for_each(|s| walk_type_text(v, s, location));
            for a in &decl.associated_types {
                if let Some(t) = &a.concrete_type {
                    walk_type(v, t, location);
                }
            }
            for m in &decl.methods {
                v.function_enter(&m.parameters);
                walk_decorators(v, &m.decorators);
                walk_generics(v, &m.type_params, &[], location);
                walk_signature(v, &m.parameters, &m.return_type, location);
                if let Some(body) = &m.body {
                    walk_block(v, body);
                }
                v.function_exit();
            }
        }
        Item::Impl { block, location } => {
            walk_decorators(v, &block.decorators);
            walk_generics(v, &block.type_params, &block.where_clause, location);
            walk_type_text(v, &block.type_name, location);
            if let Some(t) = &block.trait_name {
                walk_type_text(v, t, location);
            }
            block.trait_type_args.iter().flatten().for_each(|t| walk_type(v, t, location));
            for a in &block.associated_types {
                if let Some(t) = &a.concrete_type {
                    walk_type(v, t, location);
                }
            }
            block.functions.iter().for_each(|f| walk_function(v, f, location));
        }
        Item::Const { type_, value, location, .. } | Item::Static { type_, value, location, .. } => {
            walk_type(v, type_, location);
            walk_expr(v, value);
        }
        Item::Macro { expr, .. } => walk_expr(v, expr),
        Item::ExternLet { type_, decorators, location, .. } => {
            walk_decorators(v, decorators);
            walk_type(v, type_, location);
        }
        Item::Use { path, alias, location, .. } => v.use_item(path, alias, location),
        Item::Mod { name, items, .. } => {
            v.module_enter(name);
            walk_items(v, items);
            v.module_exit();
        }
        Item::BoundAlias { traits, location, .. } => traits.iter().for_each(|t| walk_type_text(v, t, location)),
        Item::TypeAlias { type_params, target, location, .. } => {
            walk_generics(v, type_params, &[], location);
            walk_type(v, target, location);
        }
    }
}

/// A function or method: decorators (on it, its return and its parameters), signature and body, inside its scope.
pub fn walk_function<V: Visitor>(v: &mut V, f: &FunctionDecl<'_>, loc: &Option<Location>) {
    v.function_enter(&f.parameters);
    walk_decorators(v, &f.decorators);
    walk_decorators(v, &f.return_decorators);
    walk_generics(v, &f.type_params, &f.where_clause, loc);
    walk_signature(v, &f.parameters, &f.return_type, loc);
    walk_block(v, &f.body);
    v.function_exit();
}

fn walk_signature<V: Visitor>(v: &mut V, params: &[Parameter<'_>], ret: &Option<Type>, loc: &Option<Location>) {
    for p in params {
        walk_decorators(v, &p.decorators);
        if let Some(pat) = &p.pattern {
            walk_pattern(v, pat);
        }
        walk_type(v, &p.type_, loc);
    }
    if let Some(t) = ret {
        walk_type(v, t, loc);
    }
}

/// The argument expressions of decorators: the build emits them (`@requires(..)` as an assertion, `@test(..)` cases).
pub fn walk_decorators<V: Visitor>(v: &mut V, ds: &[Decorator<'_>]) {
    for d in ds {
        d.arguments.iter().for_each(|(_, e)| walk_expr(v, e));
    }
}

fn walk_generics<V: Visitor>(v: &mut V, params: &[TypeParam], wheres: &[(String, Vec<String>)], loc: &Option<Location>) {
    params.iter().flat_map(|p| &p.bounds).for_each(|b| walk_type_text(v, b, loc));
    wheres.iter().flat_map(|(_, bs)| bs).for_each(|b| walk_type_text(v, b, loc));
}

pub fn walk_type<V: Visitor>(v: &mut V, t: &Type, loc: &Option<Location>) {
    match t {
        Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool | Type::String | Type::Infer => {}
        Type::Custom(n) | Type::Generic(n) | Type::TraitObject(n) | Type::ImplTrait(n) => walk_type_text(v, n, loc),
        Type::Parameterized(n, args) => {
            walk_type_text(v, n, loc);
            args.iter().for_each(|a| walk_type(v, a, loc));
        }
        Type::Associated(base, _) => walk_type_text(v, base, loc),
        Type::Option(t)
        | Type::Vec(t)
        | Type::Array(t, _)
        | Type::Reference(t)
        | Type::MutableReference(t)
        | Type::RawPointer { pointee: t, .. } => walk_type(v, t, loc),
        Type::Result(a, b) => {
            walk_type(v, a, loc);
            walk_type(v, b, loc);
        }
        Type::Tuple(ts) => ts.iter().for_each(|t| walk_type(v, t, loc)),
        Type::FunctionPointer { params, return_type } | Type::ClosureTrait { params, return_type, .. } => {
            params.iter().for_each(|t| walk_type(v, t, loc));
            if let Some(r) = return_type {
                walk_type(v, r, loc);
            }
        }
    }
}

/// A type or bound kept as text (`Iterator<Item = std::fs::File> + Send`): each path it names.
pub fn walk_type_text<V: Visitor>(v: &mut V, text: &str, loc: &Option<Location>) {
    for p in type_text_paths(text) {
        v.type_path(p, loc);
    }
}

/// The paths a type text names: maximal runs of identifiers joined by `::`, lifetimes left out.
pub fn type_text_paths(text: &str) -> Vec<&str> {
    let b = text.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !ident(b[i]) || b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        loop {
            while i < b.len() && ident(b[i]) {
                i += 1;
            }
            if b[i..].starts_with(b"::") && b.get(i + 2).is_some_and(|c| ident(*c)) {
                i += 2;
                continue;
            }
            break;
        }
        if start == 0 || b[start - 1] != b'\'' {
            out.push(&text[start..i]);
        }
    }
    out
}

pub fn walk_block<V: Visitor>(v: &mut V, stmts: &[&Statement<'_>]) {
    v.block_enter(stmts);
    for s in stmts {
        walk_stmt(v, s);
    }
    v.block_exit();
}

pub fn walk_pattern<V: Visitor>(v: &mut V, p: &Pattern<'_>) {
    v.pattern(p);
    match p {
        Pattern::Tuple(ps) | Pattern::Or(ps) => ps.iter().for_each(|q| walk_pattern(v, q)),
        Pattern::Reference(q) => walk_pattern(v, q),
        Pattern::EnumVariant(name, b) => {
            // a qualified variant path is emitted as written (`std::io::ErrorKind::NotFound`)
            if name.contains("::") {
                walk_type_text(v, name, &None);
            }
            match b {
                EnumPatternBinding::Tuple(ps) => ps.iter().for_each(|q| walk_pattern(v, q)),
                EnumPatternBinding::Struct(fs, _) => fs.iter().for_each(|(_, q)| walk_pattern(v, q)),
                EnumPatternBinding::None | EnumPatternBinding::Wildcard | EnumPatternBinding::Single(_) => {}
            }
        }
        Pattern::Wildcard
        | Pattern::Identifier(_)
        | Pattern::Literal(_)
        | Pattern::Range { .. }
        | Pattern::Ref(_)
        | Pattern::RefMut(_)
        | Pattern::MutBinding(_) => {}
    }
}

pub fn walk_stmt<V: Visitor>(v: &mut V, s: &Statement<'_>) {
    v.stmt(s);
    match s {
        Statement::Let {
            pattern,
            type_,
            value,
            else_block,
            location,
            ..
        } => {
            if let Some(t) = type_ {
                walk_type(v, t, location);
            }
            walk_expr(v, value);
            walk_pattern(v, pattern);
            if let Some(b) = else_block {
                walk_block(v, b);
            }
        }
        Statement::Const { type_, value, location, .. } | Statement::Static { type_, value, location, .. } => {
            walk_type(v, type_, location);
            walk_expr(v, value);
        }
        Statement::Assignment { target, value, .. } => {
            walk_expr(v, target);
            walk_expr(v, value);
        }
        Statement::Return { value, .. } => {
            if let Some(e) = value {
                walk_expr(v, e);
            }
        }
        Statement::Expression { expr, .. } => walk_expr(v, expr),
        Statement::If {
            condition,
            then_block,
            else_block,
            ..
        } => {
            walk_expr(v, condition);
            walk_block(v, then_block);
            if let Some(b) = else_block {
                walk_block(v, b);
            }
        }
        Statement::Match { value, arms, .. } => {
            walk_expr(v, value);
            for a in arms {
                v.bindings_enter();
                walk_pattern(v, &a.pattern);
                if let Some(g) = a.guard {
                    walk_expr(v, g);
                }
                walk_expr(v, a.body);
                v.bindings_exit();
            }
        }
        Statement::For {
            pattern,
            iterable,
            body,
            ..
        } => {
            walk_expr(v, iterable);
            v.bindings_enter();
            walk_pattern(v, pattern);
            walk_block(v, body);
            v.bindings_exit();
        }
        Statement::Loop { body, .. } => walk_block(v, body),
        Statement::While {
            condition, body, ..
        } => {
            walk_expr(v, condition);
            walk_block(v, body);
        }
        Statement::Defer { statement, .. } => walk_stmt(v, statement),
        Statement::Break { .. } | Statement::Continue { .. } | Statement::Use { .. } => {}
    }
}

pub fn walk_expr<V: Visitor>(v: &mut V, e: &Expression<'_>) {
    v.expr(e);
    match e {
        Expression::Literal { .. } => {}
        // a turbofish is part of the name: `Vec::<std::fs::File>::new`
        Expression::Identifier { name, location } => {
            if let Some(at) = name.find('<') {
                walk_type_text(v, &name[at..], location);
            }
        }
        Expression::Binary { left, right, .. } => {
            walk_expr(v, left);
            walk_expr(v, right);
        }
        Expression::Unary { operand, .. } => walk_expr(v, operand),
        Expression::Call {
            function,
            arguments,
            ..
        } => {
            walk_expr(v, function);
            arguments.iter().for_each(|(_, a)| walk_expr(v, a));
        }
        Expression::MethodCall {
            object,
            arguments,
            type_args,
            location,
            ..
        } => {
            type_args.iter().flatten().for_each(|t| walk_type(v, t, location));
            walk_expr(v, object);
            arguments.iter().for_each(|(_, a)| walk_expr(v, a));
        }
        Expression::FieldAccess { object, .. } => walk_expr(v, object),
        Expression::StructLiteral { name, fields, location } => {
            walk_type_text(v, name, location);
            fields.iter().for_each(|(_, f)| walk_expr(v, f));
        }
        Expression::MapLiteral { pairs, .. } => pairs.iter().for_each(|(k, val)| {
            walk_expr(v, k);
            walk_expr(v, val);
        }),
        Expression::Range { start, end, .. } => {
            walk_expr(v, start);
            walk_expr(v, end);
        }
        Expression::Closure { parameters, body, location } => {
            // an annotated parameter is kept as text: `c: std::fs::File`
            parameters.iter().filter_map(|p| p.split_once(':')).for_each(|(_, t)| walk_type_text(v, t, location));
            v.bindings_enter();
            v.closure(parameters);
            walk_expr(v, body);
            v.bindings_exit();
        }
        Expression::Cast { expr, type_, location, .. } => {
            walk_type(v, type_, location);
            walk_expr(v, expr);
        }
        Expression::TryOp { expr, .. }
        | Expression::Await { expr, .. }
        | Expression::AsyncCall { expr, .. }
        | Expression::SpawnCall { expr, .. }
        | Expression::Scope { body: expr, .. } => walk_expr(v, expr),
        Expression::Select { arms, .. } => {
            for a in arms {
                if let Some(s) = a.source {
                    walk_expr(v, s);
                }
                v.bindings_enter();
                walk_pattern(v, &a.pattern);
                walk_expr(v, a.body);
                v.bindings_exit();
            }
        }
        Expression::Index { object, index, .. } => {
            walk_expr(v, object);
            walk_expr(v, index);
        }
        Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
            elements.iter().for_each(|x| walk_expr(v, x))
        }
        Expression::MacroInvocation { args, .. } => {
            v.macro_enter(e);
            args.iter().for_each(|x| walk_expr(v, x));
            v.macro_exit();
        }
        Expression::Block { statements, .. } => walk_block(v, statements),
    }
}
