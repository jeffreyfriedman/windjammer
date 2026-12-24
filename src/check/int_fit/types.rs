//! The walk: the declared type of each expression, and the slots an integer is stored in.

mod calls;

use super::decls::{leaf, norm, Decls, Fields, Sig};
use super::{implicit, Report};
use crate::check::front::Parsed;
use crate::check::semantic::Declared;
use crate::parser::{
    BinaryOp, CompoundOp, EnumPatternBinding, Expression, FunctionDecl, Item, Literal, Parameter,
    Pattern, Statement, Type, UnaryOp,
};
use crate::type_inference::int_conversion_table::{is_lossless, IntWidth};
use crate::type_inference::int_values::{constant, fits, peel, width};
use std::collections::HashMap;

/// The type of a number written without a width: it takes the width of the first place that has one.
const UNTYPED: &str = "{integer}";

fn untyped() -> Type {
    Type::Custom(UNTYPED.to_string())
}

fn is_untyped(t: &Type) -> bool {
    matches!(t, Type::Custom(n) if n == UNTYPED)
}

fn is_float(t: &Type) -> bool {
    match peel(t) {
        Type::Float => true,
        Type::Custom(n) => n == "f32" || n == "f64",
        _ => false,
    }
}

/// Nothing is known yet that a later use could not decide.
fn is_open(t: &Type) -> bool {
    matches!(t, Type::Infer) || is_untyped(t)
}

/// The type of a value that comes from `a` or `b`.
fn either(a: Option<Type>, b: Option<Type>) -> Option<Type> {
    match (a, b) {
        (Some(a), Some(b)) if is_untyped(&a) => Some(b),
        (Some(a), _) => Some(a),
        (None, b) => b,
    }
}

/// What a `for` loop over `t` gives.
fn item_of(t: &Type) -> Option<Type> {
    match peel(t) {
        Type::Vec(item) | Type::Array(item, _) | Type::Option(item) => Some((**item).clone()),
        Type::Parameterized(name, args) => match args.as_slice() {
            [item] if matches!(leaf(name), "HashSet" | "BTreeSet" | "VecDeque" | "Iterator") => {
                Some(item.clone())
            }
            [_, _] if leaf(name).ends_with("Map") => Some(Type::Tuple(args.clone())),
            _ => None,
        },
        _ => None,
    }
}

/// The type a closure parameter's text names, when it is a number type.
fn scalar(text: &str) -> Type {
    let t = Type::Custom(text.trim_start_matches('&').to_string());
    if text == "float" {
        Type::Float
    } else if width(&t).is_some() || is_float(&t) {
        t
    } else {
        Type::Infer
    }
}

/// `t` with each type parameter replaced by the type given for it.
fn filled(t: &Type, parameters: &[String], given: &HashMap<String, Type>) -> Type {
    let part = |t: &Type| Box::new(filled(t, parameters, given));
    match t {
        Type::Custom(n) | Type::Generic(n) if parameters.contains(n) => {
            given.get(n).cloned().unwrap_or(Type::Infer)
        }
        Type::Parameterized(n, args) => Type::Parameterized(
            n.clone(),
            args.iter().map(|a| filled(a, parameters, given)).collect(),
        ),
        Type::Vec(t) => Type::Vec(part(t)),
        Type::Option(t) => Type::Option(part(t)),
        Type::Result(a, b) => Type::Result(part(a), part(b)),
        Type::Reference(t) => Type::Reference(part(t)),
        Type::Tuple(items) => {
            Type::Tuple(items.iter().map(|t| filled(t, parameters, given)).collect())
        }
        t => t.clone(),
    }
}

/// What a reference or a smart pointer points to.
fn through(t: &Type) -> &Type {
    match peel(t) {
        Type::Parameterized(name, args)
            if matches!(leaf(name), "Box" | "Rc" | "Arc") && args.len() == 1 =>
        {
            through(&args[0])
        }
        t => t,
    }
}

/// The name of a user or std type, without its arguments.
fn name_of(t: &Type) -> Option<&str> {
    match peel(t) {
        Type::Custom(name) | Type::Parameterized(name, _) => Some(leaf(name)),
        _ => None,
    }
}

#[derive(Clone)]
struct Local {
    ty: Type,
    /// The binding's number in its function: what a later use decides about it holds in the next pass.
    id: usize,
    /// The value, for an unchanging `let` of a constant.
    value: Option<i128>,
}

pub(super) struct Walk<'a, 'o> {
    decls: &'a Decls<'a>,
    std: Option<&'a Declared>,
    file: &'a Parsed,
    report: Report<'a, 'o>,
    /// `use std::strings` makes `strings` that module.
    modules: HashMap<String, String>,
    /// Names another crate's import brings in, and whether what that crate declares is known.
    foreign: HashMap<String, bool>,
    scopes: Vec<HashMap<String, Local>>,
    /// Types the uses of a binding decided, by the binding's number.
    decided: HashMap<usize, Type>,
    bindings: usize,
    /// The passes before the last only decide types.
    reporting: bool,
    returns: Option<Type>,
    self_type: Option<String>,
}

const PASSES: usize = 3;

impl<'a, 'o> Walk<'a, 'o> {
    pub fn new(
        decls: &'a Decls<'a>,
        std: Option<&'a Declared>,
        file: &'a Parsed,
        report: Report<'a, 'o>,
    ) -> Self {
        let modules = crate::check::std_calls::std_imports(&file.program.items);
        let foreign = decls.foreign(&file.program.items);
        Self {
            decls,
            std,
            file,
            report,
            modules,
            foreign,
            scopes: vec![HashMap::new()],
            decided: HashMap::new(),
            bindings: 0,
            reporting: true,
            returns: None,
            self_type: None,
        }
    }

    pub fn run(mut self) {
        let file = self.file;
        self.items(&file.program.items);
    }

    fn items(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Function { decl, .. } => self.function(decl),
                Item::Impl { block, .. } => {
                    self.self_type = Some(leaf(&block.type_name).to_string());
                    block.functions.iter().for_each(|f| self.function(f));
                    self.self_type = None;
                }
                Item::Trait { decl, .. } => {
                    self.self_type = Some(decl.name.clone());
                    for m in &decl.methods {
                        if let Some(body) = &m.body {
                            self.body(&m.parameters, m.return_type.as_ref(), body);
                        }
                    }
                    self.self_type = None;
                }
                Item::Const { type_, value, .. } | Item::Static { type_, value, .. } => {
                    self.scopes = vec![HashMap::new()];
                    self.store(&norm(type_), value, "");
                }
                Item::Mod { items, .. } => self.items(items),
                _ => {}
            }
        }
    }

    fn function(&mut self, f: &FunctionDecl<'_>) {
        self.body(&f.parameters, f.return_type.as_ref(), &f.body);
    }

    fn body(&mut self, params: &[Parameter<'_>], returns: Option<&Type>, body: &[&Statement<'_>]) {
        self.returns = returns.map(norm);
        self.decided.clear();
        for pass in 1..=PASSES {
            self.reporting = pass == PASSES;
            self.bindings = 0;
            self.scopes = vec![HashMap::new()];
            for p in params.iter().filter(|p| p.name != "self") {
                self.bind(&p.name, norm(&p.type_), None);
            }
            match self.returns.clone() {
                Some(t) => self.block_into(body, &t, " in return value"),
                None => {
                    self.block(body);
                }
            }
        }
        self.reporting = true;
    }

    // Names.

    fn bind(&mut self, name: &str, ty: Type, value: Option<i128>) {
        let id = self.bindings;
        self.bindings += 1;
        let open = is_open(&ty)
            || matches!(&ty, Type::Vec(item) if is_open(item))
            || matches!(&ty, Type::Parameterized(_, args) if args.iter().all(is_open));
        let ty = if open {
            self.decided.get(&id).cloned().unwrap_or(ty)
        } else {
            ty
        };
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), Local { ty, id, value });
        }
    }

    fn local(&self, name: &str) -> Option<&Local> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    /// A use decides the type of the binding `name`.
    fn decide(&mut self, name: &str, ty: &Type) {
        let Some(local) = self.scopes.iter_mut().rev().find_map(|s| s.get_mut(name)) else {
            return;
        };
        local.ty = ty.clone();
        self.decided.insert(local.id, ty.clone());
    }

    /// The untyped numbers in `e` take the width of `ty`.
    fn take_width(&mut self, e: &Expression<'_>, ty: &Type) {
        if width(ty).is_none() {
            return;
        }
        match e {
            Expression::Identifier { name, .. }
                if self.local(name).is_some_and(|l| is_untyped(&l.ty)) =>
            {
                self.decide(name, peel(ty))
            }
            Expression::Binary {
                left, op, right, ..
            } if !matches!(op, BinaryOp::Shl | BinaryOp::Shr) => {
                self.take_width(left, ty);
                self.take_width(right, ty);
            }
            _ => {}
        }
    }

    /// Where the declaration of `path` is: in this program, or in a package it depends on. `None`: in a crate whose
    /// declarations are not known.
    fn home(&self, path: &str) -> Option<&'a Decls<'a>> {
        let decls: &'a Decls<'a> = self.decls;
        let first = path.split("::").next().unwrap_or(path);
        let owner = path
            .rsplit_once("::")
            .map_or(path, |(owner, _)| leaf(owner));
        let imported = self.foreign.get(first).or_else(|| self.foreign.get(owner));
        match imported {
            Some(false) => None,
            Some(true) => decls.dependencies.as_deref(),
            None if path.contains("::") && decls.is_package(first) => decls.dependencies.as_deref(),
            None => Some(decls),
        }
    }

    fn resolve(&self, t: Type) -> Type {
        self.decls.resolve(t, &self.file.file)
    }

    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push(HashMap::new());
        let r = f(self);
        self.scopes.pop();
        r
    }

    // Slots.

    fn constant(&self, e: &Expression<'_>) -> Option<i128> {
        constant(e, &|name| match self.local(name) {
            Some(local) => local.value,
            None => self.home(name)?.constant_value(name, &self.file.file),
        })
    }

    /// Report the constant `e` when `to` cannot hold it; whether it is a constant that fits.
    fn constant_fits(&mut self, e: &Expression<'_>, to: IntWidth) -> Option<bool> {
        let n = self.constant(e)?;
        let ok = fits(n, to);
        if !ok && self.reporting {
            self.report.does_not_fit(e, n, to);
        }
        Some(ok)
    }

    /// `value` is stored where `want` is declared.
    fn store(&mut self, want: &Type, value: &Expression<'_>, slot: &str) {
        let want = self.resolve(want.clone());
        if self.store_parts(&want, value, slot) {
            return;
        }
        let found = self.type_of(value);
        let Some(to) = width(&want) else { return };
        if self.constant_fits(value, to) == Some(false) {
            return;
        }
        let Some(found) = found else {
            return self.mixed(value, to, slot);
        };
        if is_untyped(&found) {
            self.take_width(value, &want);
        } else if let Some(from) = width(&found).filter(|from| !implicit(*from, to)) {
            if self.reporting {
                self.report.narrowed(value, from, to, slot);
            }
        }
    }

    /// `a + b` of two widths, neither of which holds the other: it does not fit where one of them is too wide.
    fn mixed(&mut self, value: &Expression<'_>, to: IntWidth, slot: &str) {
        let Expression::Binary { left, right, .. } = value else {
            return;
        };
        let widths = self
            .unreported(|w| [w.type_of(left), w.type_of(right)])
            .map(|t| t.as_ref().and_then(width));
        let [Some(a), Some(b)] = widths else { return };
        let wider = if a.bits() >= b.bits() { a } else { b };
        if wider.bits() > to.bits() && self.reporting {
            self.report.narrowed(value, wider, to, slot);
        }
    }

    /// The parts of a value that is made of others are stored one by one: list elements, tuple parts, `Some(x)`, the
    /// ends of a block.
    fn store_parts(&mut self, want: &Type, value: &Expression<'_>, slot: &str) -> bool {
        match (value, peel(want)) {
            (Expression::Block { statements, .. }, _) => self.block_into(statements, want, slot),
            (
                Expression::Unary {
                    op: UnaryOp::Ref | UnaryOp::MutRef,
                    operand,
                    ..
                },
                inner,
            ) => self.store(&inner.clone(), operand, slot),
            (Expression::Array { elements, .. }, Type::Vec(item) | Type::Array(item, _)) => {
                elements.iter().for_each(|e| self.store(item, e, slot));
            }
            (Expression::Tuple { elements, .. }, Type::Tuple(types))
                if types.len() == elements.len() =>
            {
                types
                    .iter()
                    .zip(elements)
                    .for_each(|(t, e)| self.store(t, e, slot));
            }
            (
                Expression::Call {
                    function: Expression::Identifier { name, .. },
                    arguments,
                    ..
                },
                wrapper,
            ) => {
                let inner = match (name.as_str(), wrapper) {
                    ("Some", Type::Option(t))
                    | ("Ok", Type::Result(t, _))
                    | ("Err", Type::Result(_, t)) => t,
                    _ => return false,
                };
                let [(None, e)] = arguments.as_slice() else {
                    return false;
                };
                self.store(inner, e, slot);
            }
            _ => return false,
        }
        true
    }

    fn arguments(
        &mut self,
        sig: Option<&Sig>,
        arguments: &[(Option<String>, &Expression<'_>)],
        callee: &str,
    ) {
        let slot = format!(" in argument of `{callee}`");
        match sig {
            Some(s)
                if s.params.len() == arguments.len()
                    && arguments.iter().all(|(label, _)| label.is_none()) =>
            {
                for (t, (_, e)) in s.params.iter().zip(arguments) {
                    if name_of(t).is_some_and(|n| s.generics.iter().any(|g| g == n)) {
                        self.type_of(e);
                    } else {
                        self.store(t, e, &slot);
                    }
                }
            }
            _ => arguments.iter().for_each(|(_, e)| {
                self.type_of(e);
            }),
        }
    }

    fn initializers(
        &mut self,
        owner: &str,
        declared: Option<&Fields>,
        fields: &[(String, &Expression<'_>)],
    ) {
        for (field, value) in fields {
            match declared.and_then(|d| d.iter().find(|(n, _)| n == field)) {
                Some((_, t)) => self.store(t, value, &format!(" in field `{field}` of `{owner}`")),
                None => {
                    self.type_of(value);
                }
            }
        }
    }

    // Statements.

    fn block(&mut self, body: &[&Statement<'_>]) -> Option<Type> {
        self.scoped(|w| {
            let (last, before) = body.split_last()?;
            before.iter().for_each(|s| w.statement(s));
            w.value_of(last)
        })
    }

    fn block_into(&mut self, body: &[&Statement<'_>], want: &Type, slot: &str) {
        self.scoped(|w| {
            let Some((last, before)) = body.split_last() else {
                return;
            };
            before.iter().for_each(|s| w.statement(s));
            w.value_into(last, want, slot);
        });
    }

    /// The last statement of a block whose value is stored in `want`.
    fn value_into(&mut self, s: &Statement<'_>, want: &Type, slot: &str) {
        match s {
            Statement::Expression { expr, .. } => self.store(want, expr, slot),
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.type_of(condition);
                self.block_into(then_block, want, slot);
                if let Some(b) = else_block {
                    self.block_into(b, want, slot);
                }
            }
            Statement::Match { value, arms, .. } => {
                let of = self.type_of(value);
                for arm in arms {
                    self.scoped(|w| {
                        w.pattern(&arm.pattern, of.clone());
                        if let Some(g) = arm.guard {
                            w.type_of(g);
                        }
                        w.store(want, arm.body, slot);
                    });
                }
            }
            s => self.statement(s),
        }
    }

    fn value_of(&mut self, s: &Statement<'_>) -> Option<Type> {
        match s {
            Statement::Expression { expr, .. } => self.type_of(expr),
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.type_of(condition);
                let then = self.block(then_block);
                let other = else_block.as_ref().and_then(|b| self.block(b));
                either(then, other)
            }
            Statement::Match { value, arms, .. } => {
                let of = self.type_of(value);
                let mut result = None;
                for arm in arms {
                    let t = self.scoped(|w| {
                        w.pattern(&arm.pattern, of.clone());
                        if let Some(g) = arm.guard {
                            w.type_of(g);
                        }
                        w.type_of(arm.body)
                    });
                    result = either(result, t);
                }
                result
            }
            s => {
                self.statement(s);
                None
            }
        }
    }

    fn statement(&mut self, s: &Statement<'_>) {
        match s {
            Statement::Let {
                pattern,
                type_,
                value,
                else_block,
                mutable,
                ..
            } => {
                let ty = match type_ {
                    Some(t) if !matches!(t, Type::Infer) => {
                        let t = norm(t);
                        self.store(&t, value, " in initializer");
                        Some(self.resolve(t))
                    }
                    _ => self.type_of(value),
                };
                if let Some(b) = else_block {
                    self.block(b);
                }
                match pattern {
                    Pattern::Identifier(name) => {
                        let n = self.constant(value).filter(|_| !mutable);
                        self.bind(name, ty.unwrap_or(Type::Infer), n);
                    }
                    p => self.pattern(p, ty),
                }
            }
            Statement::Const {
                name, type_, value, ..
            }
            | Statement::Static {
                name, type_, value, ..
            } => {
                let t = norm(type_);
                self.store(&t, value, "");
                let n = self.constant(value);
                self.bind(name, t, n);
            }
            Statement::Assignment {
                target,
                value,
                compound_op,
                ..
            } => self.assignment(target, value, compound_op.as_ref()),
            Statement::Return { value: Some(v), .. } => match self.returns.clone() {
                Some(t) => self.store(&t, v, " in return value"),
                None => {
                    self.type_of(v);
                }
            },
            Statement::Expression { expr, .. } => {
                self.type_of(expr);
            }
            Statement::If { .. } | Statement::Match { .. } => {
                self.value_of(s);
            }
            Statement::For {
                pattern,
                iterable,
                body,
                ..
            } => {
                let item = self.type_of(iterable).and_then(|t| item_of(&t));
                self.scoped(|w| {
                    w.pattern(pattern, item);
                    w.block(body);
                    // the bounds have the width that the body gives the counter
                    if let (Pattern::Identifier(name), Expression::Range { start, end, .. }) =
                        (pattern, *iterable)
                    {
                        if let Some(to) = w.local(name).and_then(|l| width(&l.ty)) {
                            w.constant_fits(start, to);
                            w.constant_fits(end, to);
                        }
                    }
                });
            }
            Statement::Loop { body, .. } => {
                self.block(body);
            }
            Statement::While {
                condition, body, ..
            } => {
                self.type_of(condition);
                self.block(body);
            }
            Statement::Defer { statement, .. } => self.statement(statement),
            Statement::Break { value: Some(v), .. } => {
                self.type_of(v);
            }
            _ => {}
        }
    }

    fn assignment(
        &mut self,
        target: &Expression<'_>,
        value: &Expression<'_>,
        op: Option<&CompoundOp>,
    ) {
        match self.type_of(target) {
            Some(t) if is_untyped(&t) => {
                if let Some(v) = self.type_of(value) {
                    self.take_width(target, &v);
                }
            }
            Some(_) if self.may_be_int(target) => {
                self.type_of(value);
            }
            Some(t) if !matches!(op, Some(CompoundOp::Shl | CompoundOp::Shr)) => {
                self.store(&t, value, " in assignment")
            }
            _ => {
                self.type_of(value);
            }
        }
    }

    /// A binding of no declared type that a use made a `usize` (`i < xs.len()`) can be an `int` as well.
    fn may_be_int(&self, target: &Expression<'_>) -> bool {
        let Expression::Identifier { name, .. } = target else {
            return false;
        };
        self.local(name).is_some_and(|l| {
            self.decided.contains_key(&l.id) && width(&l.ty) == Some(IntWidth::Usize)
        })
    }

    fn pattern(&mut self, p: &Pattern<'_>, t: Option<Type>) {
        match p {
            Pattern::Identifier(n)
            | Pattern::Ref(n)
            | Pattern::RefMut(n)
            | Pattern::MutBinding(n) => {
                self.bind(n, t.unwrap_or(Type::Infer), None);
            }
            Pattern::Reference(p) => self.pattern(p, t.map(|t| peel(&t).clone())),
            Pattern::Tuple(parts) => {
                let types = match t.as_ref().map(peel) {
                    Some(Type::Tuple(types)) if types.len() == parts.len() => {
                        types.iter().cloned().map(Some).collect()
                    }
                    _ => vec![None; parts.len()],
                };
                parts
                    .iter()
                    .zip(types)
                    .for_each(|(p, t)| self.pattern(p, t));
            }
            Pattern::Or(parts) => parts.iter().for_each(|p| self.pattern(p, t.clone())),
            Pattern::EnumVariant(name, binding) => self.variant_pattern(name, binding, t),
            _ => {}
        }
    }

    fn variant_pattern(&mut self, name: &str, binding: &EnumPatternBinding<'_>, t: Option<Type>) {
        let one = |t: &Type| vec![("0".to_string(), t.clone())];
        let fields: Fields = match (leaf(name), t.as_ref().map(peel)) {
            ("Some", Some(Type::Option(t)))
            | ("Ok", Some(Type::Result(t, _)))
            | ("Err", Some(Type::Result(_, t))) => one(t),
            (variant, of) => {
                let owner = name
                    .rsplit_once("::")
                    .map(|(owner, _)| leaf(owner))
                    .or_else(|| of.and_then(name_of));
                owner
                    .and_then(|o| self.decls.variant(o, variant, &self.file.file))
                    .cloned()
                    .unwrap_or_default()
            }
        };
        let field = |key: &str| {
            fields
                .iter()
                .find(|(n, _)| n == key)
                .map(|(_, t)| t.clone())
        };
        match binding {
            EnumPatternBinding::Single(n) => self.bind(n, field("0").unwrap_or(Type::Infer), None),
            EnumPatternBinding::Tuple(parts) => {
                parts
                    .iter()
                    .enumerate()
                    .for_each(|(i, p)| self.pattern(p, field(&i.to_string())));
            }
            EnumPatternBinding::Struct(parts, _) => {
                parts.iter().for_each(|(n, p)| self.pattern(p, field(n)))
            }
            _ => {}
        }
    }

    // Expressions.

    /// The declared type of `e`; `None` when no declaration gives one.
    fn type_of(&mut self, e: &Expression<'_>) -> Option<Type> {
        match e {
            Expression::Literal { value, .. } => Some(match value {
                Literal::Int(_) => untyped(),
                Literal::IntSuffixed(_, suffix) => Type::Custom(suffix.clone()),
                // past `u64`: its place decides whether it is a `u128` or an `i128`
                Literal::Wide(_) => untyped(),
                Literal::Float(_) => Type::Float,
                Literal::String(_) => Type::String,
                Literal::Char(_) => Type::Custom("char".to_string()),
                Literal::Bool(_) => Type::Bool,
            }),
            Expression::Identifier { name, .. } => self.name(name),
            Expression::Binary {
                left, op, right, ..
            } => self.binary(left, *op, right),
            Expression::Unary { op, operand, .. } => {
                let t = self.type_of(operand)?;
                Some(match op {
                    UnaryOp::Deref => through(&t).clone(),
                    UnaryOp::Ref | UnaryOp::MutRef => Type::Reference(Box::new(t)),
                    UnaryOp::Neg | UnaryOp::Not => t,
                })
            }
            Expression::Cast {
                expr,
                type_,
                wrapping,
                ..
            } => {
                self.type_of(expr);
                let to = self.resolve(norm(type_));
                if let Some(w) = width(&to).filter(|_| !wrapping) {
                    self.constant_fits(expr, w);
                }
                Some(to)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => self.call(function, arguments),
            Expression::MethodCall {
                object,
                method,
                type_args,
                arguments,
                ..
            } => self.method_call(
                object,
                method,
                type_args.as_deref().unwrap_or_default(),
                arguments,
            ),
            Expression::FieldAccess { object, field, .. } => {
                let of = self.type_of(object)?;
                if let Type::Tuple(types) = peel(&of) {
                    return field
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| types.get(i).cloned());
                }
                let of = self.resolve(through(&of).clone());
                let fields = self.decls.fields(name_of(&of)?, &self.file.file)?;
                let t = fields
                    .iter()
                    .find(|(n, _)| n == field)
                    .map(|(_, t)| self.resolve(t.clone()))?;
                let Type::Parameterized(name, args) = &of else {
                    return Some(t);
                };
                let parameters = self.decls.parameters(leaf(name), &self.file.file);
                let given = parameters
                    .iter()
                    .cloned()
                    .zip(args.iter().cloned())
                    .collect();
                Some(filled(&t, parameters, &given))
            }
            Expression::StructLiteral { name, fields, .. } => self.struct_literal(name, fields),
            Expression::Index { object, index, .. } => {
                let of = self.type_of(object);
                self.type_of(index);
                match (peel(&of?), index) {
                    (t, Expression::Range { .. }) => Some(t.clone()),
                    (Type::Parameterized(name, args), _) if leaf(name).ends_with("Map") => {
                        args.get(1).cloned()
                    }
                    (t, _) => item_of(t),
                }
            }
            e => self.compound(e),
        }
    }

    fn compound(&mut self, e: &Expression<'_>) -> Option<Type> {
        match e {
            Expression::MapLiteral { pairs, .. } => {
                for (k, v) in pairs {
                    self.type_of(k);
                    self.type_of(v);
                }
                None
            }
            Expression::Range { start, end, .. } => {
                let (a, b) = self.peers(start, end);
                Some(Type::Vec(Box::new(peel(&either(a, b)?).clone())))
            }
            Expression::Closure {
                parameters, body, ..
            } => {
                let returns = self.closure(parameters, body, &[]);
                let params = parameters
                    .iter()
                    .map(|p| {
                        p.split_once(':')
                            .map_or(Type::Infer, |(_, t)| scalar(t.trim()))
                    })
                    .collect();
                Some(Type::FunctionPointer {
                    params,
                    return_type: returns.map(Box::new),
                })
            }
            Expression::Tuple { elements, .. } => Some(Type::Tuple(
                elements
                    .iter()
                    .map(|e| self.type_of(e).unwrap_or(Type::Infer))
                    .collect(),
            )),
            Expression::Array { elements, .. } => {
                let item = elements
                    .iter()
                    .fold(None, |t, e| either(t, self.type_of(e)));
                Some(Type::Vec(Box::new(item.unwrap_or(Type::Infer))))
            }
            Expression::MacroInvocation { name, args, .. } => {
                let first = args.iter().fold(None, |first, e| {
                    let t = self.type_of(e);
                    first.or(Some(t))
                });
                match name.as_str() {
                    "vec" => Some(Type::Vec(Box::new(first.flatten().unwrap_or(Type::Infer)))),
                    "format" => Some(Type::String),
                    _ => None,
                }
            }
            Expression::TryOp { expr, .. } => match self.type_of(expr)? {
                Type::Option(t) | Type::Result(t, _) => Some(*t),
                _ => None,
            },
            Expression::Await { expr, .. }
            | Expression::AsyncCall { expr, .. }
            | Expression::SpawnCall { expr, .. } => {
                self.type_of(expr);
                None
            }
            Expression::Scope { body, .. } => self.type_of(body),
            Expression::Block { statements, .. } => self.block(statements),
            _ => None,
        }
    }

    fn name(&self, name: &str) -> Option<Type> {
        if let Some(local) = self.local(name) {
            return Some(local.ty.clone());
        }
        if name == "self" {
            return self.self_type.clone().map(Type::Custom);
        }
        let limit = name
            .strip_suffix("::MAX")
            .or_else(|| name.strip_suffix("::MIN"));
        if let Some(w) = limit.filter(|w| IntWidth::from_name(w).is_some()) {
            return Some(Type::Custom(w.to_string()));
        }
        self.home(name)?.constant_type(name, &self.file.file)
    }

    /// The types of two values that share one width.
    fn peers(
        &mut self,
        left: &Expression<'_>,
        right: &Expression<'_>,
    ) -> (Option<Type>, Option<Type>) {
        let (l, r) = (self.type_of(left), self.type_of(right));
        if let (Some(l), Some(r)) = (&l, &r) {
            if is_untyped(l) {
                self.take_width(left, r);
            }
            if is_untyped(r) {
                self.take_width(right, l);
            }
        }
        (l, r)
    }

    fn binary(
        &mut self,
        left: &Expression<'_>,
        op: BinaryOp,
        right: &Expression<'_>,
    ) -> Option<Type> {
        use BinaryOp::*;
        match op {
            Shl | Shr => {
                let t = self.type_of(left);
                self.type_of(right);
                return t.map(|t| peel(&t).clone());
            }
            And | Or => {
                self.type_of(left);
                self.type_of(right);
                return Some(Type::Bool);
            }
            _ => {}
        }
        let (l, r) = self.peers(left, right);
        if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
            return Some(Type::Bool);
        }
        let (l, r) = (l?, r?);
        if is_float(&l) || is_float(&r) {
            return Some(Type::Float);
        }
        // a mix has the width that holds both; without one it has none here
        match (width(&l), width(&r)) {
            (Some(a), Some(b)) if is_lossless(b, a) => Some(peel(&l).clone()),
            (Some(a), Some(b)) if is_lossless(a, b) => Some(peel(&r).clone()),
            (Some(_), None) if is_untyped(&r) => Some(peel(&l).clone()),
            (None, Some(_)) if is_untyped(&l) => Some(peel(&r).clone()),
            (None, None) if is_untyped(&l) && is_untyped(&r) => Some(l),
            _ => None,
        }
    }

    fn closure(
        &mut self,
        parameters: &[String],
        body: &Expression<'_>,
        types: &[Type],
    ) -> Option<Type> {
        self.scoped(|w| {
            for (i, p) in parameters.iter().enumerate() {
                // an annotated parameter is kept as text: `n: int`
                let (name, written) = p
                    .split_once(':')
                    .map_or((p.as_str(), None), |(n, t)| (n, Some(scalar(t.trim()))));
                let ty = written
                    .or_else(|| types.get(i).cloned())
                    .unwrap_or(Type::Infer);
                w.bind(name.trim().trim_start_matches('&'), ty, None);
            }
            let returns = w.returns.take();
            let t = w.type_of(body);
            w.returns = returns;
            t
        })
    }

    fn struct_literal(&mut self, name: &str, fields: &[(String, &Expression<'_>)]) -> Option<Type> {
        let owner = if leaf(name) == "Self" {
            self.self_type.clone()?
        } else {
            leaf(name).to_string()
        };
        let of_enum = name.rsplit_once("::").map(|(e, _)| leaf(e).to_string());
        let decls = self.home(name);
        let variant = of_enum
            .as_ref()
            .and_then(|e| decls?.variant(e, &owner, &self.file.file));
        let declared = variant.or_else(|| decls?.fields(&owner, &self.file.file));
        self.initializers(&owner, declared, fields);
        if variant.is_some() {
            return of_enum.map(Type::Custom);
        }
        // `G { v: n }` of a `struct G<T> { v: T }`: the fields give the type parameters
        let parameters = decls
            .map(|d| d.parameters(&owner, &self.file.file))
            .unwrap_or_default();
        let mut args = Vec::new();
        for parameter in parameters {
            let field = declared
                .into_iter()
                .flatten()
                .find(|(_, t)| matches!(t, Type::Custom(n) | Type::Generic(n) if n == parameter));
            let value = field.and_then(|(n, _)| fields.iter().find(|(given, _)| given == n));
            args.push(
                value
                    .and_then(|(_, e)| self.unreported(|w| w.type_of(e)))
                    .unwrap_or(Type::Infer),
            );
        }
        Some(if args.is_empty() {
            Type::Custom(owner)
        } else {
            Type::Parameterized(owner, args)
        })
    }
}
