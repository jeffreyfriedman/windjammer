//! Static types that no single declaration spells: a field of `Holder<int>`, an element of a tuple, what a `Box`
//! holds, what a generic function returns here, a constant of another module. A number of unknown type falls to the
//! legacy width deciders, which print a literal beside it as `i32`; these are the types that keep it from getting there.

use super::numeric::{contains_unfixed, numeric_base_of, strip_refs};
use super::structure::{expand_aliases, substitute_params};
use super::*;
use crate::ir::constraints::Part;
use crate::parser::ast::core::EnumPatternBinding;
use std::collections::BTreeMap;

/// Smart pointers whose value `*p` is their one type argument.
const POINTERS: [&str; 3] = ["Box", "Rc", "Arc"];

/// The type whose fields `b.v` reads: `Row` for a `Box<Row>`.
pub(super) fn behind_pointer(ty: &Type) -> &Type {
    match strip_refs(ty) {
        Type::Parameterized(n, args) if args.len() == 1 && POINTERS.contains(&n.as_str()) => behind_pointer(&args[0]),
        other => other,
    }
}

/// Does `t` name one of `params`?
fn mentions(t: &Type, params: &[String]) -> bool {
    match t {
        Type::Custom(n) | Type::Generic(n) => params.contains(n),
        Type::Reference(x) | Type::MutableReference(x) | Type::Option(x) | Type::Vec(x) | Type::Array(x, _) => mentions(x, params),
        Type::Result(a, b) => mentions(a, params) || mentions(b, params),
        Type::Parameterized(_, xs) | Type::Tuple(xs) => xs.iter().any(|x| mentions(x, params)),
        _ => false,
    }
}

/// The type parameters a signature's type names (`T` in `Vec<T>`).
fn type_parameters(t: &Type, out: &mut Vec<String>) {
    match t {
        Type::Custom(n) | Type::Generic(n) if crate::analyzer::Analyzer::is_generic_type_param(t) => {
            if !out.contains(n) {
                out.push(n.clone());
            }
        }
        Type::Reference(x) | Type::MutableReference(x) | Type::Option(x) | Type::Vec(x) | Type::Array(x, _) => type_parameters(x, out),
        Type::Result(a, b) => {
            type_parameters(a, out);
            type_parameters(b, out);
        }
        Type::Parameterized(_, xs) | Type::Tuple(xs) => xs.iter().for_each(|x| type_parameters(x, out)),
        _ => {}
    }
}

/// The type arguments that make `pattern` the type `actual` (`Vec<T>` against `Vec<int>`: `T` is `int`).
fn bind_params(pattern: &Type, actual: &Type, params: &[String], bound: &mut BTreeMap<String, Type>) {
    match (pattern, actual) {
        (Type::Custom(n) | Type::Generic(n), _) if params.contains(n) => {
            bound.entry(n.clone()).or_insert_with(|| strip_refs(actual).clone());
        }
        (Type::Reference(p) | Type::MutableReference(p), a) => bind_params(p, strip_refs(a), params, bound),
        (p, Type::Reference(a) | Type::MutableReference(a)) => bind_params(p, a, params, bound),
        (Type::Vec(p), Type::Vec(a)) | (Type::Option(p), Type::Option(a)) | (Type::Array(p, _), Type::Array(a, _)) => bind_params(p, a, params, bound),
        (Type::Result(p, q), Type::Result(a, b)) => {
            bind_params(p, a, params, bound);
            bind_params(q, b, params, bound);
        }
        (Type::Parameterized(m, ps), Type::Parameterized(n, xs)) if m == n && ps.len() == xs.len() => {
            ps.iter().zip(xs).for_each(|(p, a)| bind_params(p, a, params, bound));
        }
        (Type::Tuple(ps), Type::Tuple(xs)) if ps.len() == xs.len() => ps.iter().zip(xs).for_each(|(p, a)| bind_params(p, a, params, bound)),
        _ => {}
    }
}

impl<'a, 'ast> AstConstraintWalker<'a, 'ast> {
    /// Walk an expression, returning a constraint var representing its result type.
    pub(super) fn walk_expression(&mut self, expr: &Expression<'ast>) -> ConstraintVar {
        let value = self.walk_expression_parts(expr);
        if let Some(key) = crate::ir::numeric_facts::conversion_key(expr).filter(|(_, _, kind)| *kind != 0 && !numeric::is_borrow_initializer(expr)) {
            self.operand_vars.push((key, value));
        }
        value
    }

    /// The solver's view of a written type, with the file's `type` aliases replaced by what they name.
    pub(super) fn base_of(&self, ty: &Type) -> BaseType {
        parser_type_to_base_type(&expand_aliases(ty, &self.analyzed.type_aliases))
    }

    /// The type parameters struct or enum `name` declares (`["T"]` for `struct Holder<T>`); none for any other type.
    fn struct_params(&self, name: &str) -> &'a [String] {
        let analyzed: &'a AnalyzedFunction<'ast> = self.analyzed;
        let leaf = name.rsplit("::").next().unwrap_or(name);
        analyzed.generic_types.get(leaf).map_or(&[], Vec::as_slice)
    }

    /// `ty`, written in the declaration of `receiver`'s struct, as it reads on that receiver: the `T` of `Holder<T>` is
    /// `int` on a `Holder<int>`. `None` where the receiver's arguments are not known.
    pub(super) fn of_receiver(&self, receiver: &Type, ty: &Type) -> Option<Type> {
        let (name, args) = match strip_refs(receiver) {
            Type::Parameterized(n, args) => (n.as_str(), args.as_slice()),
            Type::Custom(n) => (n.as_str(), &[][..]),
            _ => return Some(ty.clone()),
        };
        let params = self.struct_params(name);
        if !mentions(ty, params) {
            return Some(ty.clone());
        }
        (params.len() == args.len()).then(|| substitute_params(ty, params, args))
    }

    /// A field of a struct with type parameters, on a value of known type: `Some(None)` where its type depends on an
    /// argument that is not known. `None` for a field of any other value.
    pub(super) fn field_of_generic(&self, object: &Expression<'ast>, expr: &Expression<'ast>) -> Option<Option<Type>> {
        let Expression::FieldAccess { field, .. } = expr else { return None };
        if self.analyzed.generic_types.is_empty() {
            return None;
        }
        let receiver = self.static_type(object)?;
        let base = crate::ir::receiver_type::type_to_struct_base(&receiver)?;
        (!self.struct_params(&base).is_empty()).then(|| self.declared_field_type(&receiver, field))
    }

    /// The type a method declared `-> Self` returns: the receiver's own, with its arguments.
    pub(super) fn own_type(receiver: &Type, base: String) -> Type {
        match strip_refs(receiver) {
            Type::Parameterized(_, args) if !args.is_empty() => Type::Parameterized(base, args.clone()),
            _ => Type::Custom(base),
        }
    }

    /// `Holder { v: n }`: a `Holder<int>` when the values given to the fields declared `T` have static types, else `Holder`.
    pub(super) fn struct_literal_type(&self, name: &str, values: &[(String, &'ast Expression<'ast>)]) -> Type {
        let plain = Type::Custom(name.to_string());
        let params = self.struct_params(name);
        if params.is_empty() {
            return plain;
        }
        let Some(declared) = self.struct_field_types.and_then(|f| f.get(name)) else { return plain };
        let mut bound = BTreeMap::new();
        for (field, value) in values {
            if let (Some(pattern), Some(actual)) = (declared.get(field), self.static_type(value)) {
                bind_params(pattern, &actual, params, &mut bound);
            }
        }
        let args: Option<Vec<Type>> = params.iter().map(|p| bound.get(p).cloned()).collect();
        args.map_or(plain, |args| Type::Parameterized(name.to_string(), args))
    }

    /// What a call of `sig` returns here: the arguments fix the type parameters its result names (`same(n)` of
    /// `fn same<T>(x: T) -> T` is `n`'s type).
    pub(super) fn instantiated_return(&self, sig: &FunctionSignature, arguments: &[(Option<String>, &'ast Expression<'ast>)]) -> Option<Type> {
        let ret = sig.return_type.clone()?;
        let formals: Vec<&Type> = (0..arguments.len())
            .filter_map(|i| sig.formal_param_type(sig.arg_param_index(i)).or_else(|| sig.param_types.get(sig.arg_param_index(i))))
            .collect();
        let mut params = Vec::new();
        formals.iter().for_each(|t| type_parameters(t, &mut params));
        if !mentions(&ret, &params) {
            return Some(ret);
        }
        let mut bound = BTreeMap::new();
        for (formal, (_, arg)) in formals.into_iter().zip(arguments) {
            if let Some(actual) = self.static_type(arg) {
                bind_params(formal, &actual, &params, &mut bound);
            }
        }
        // One that no argument fixes stays as written.
        let args: Vec<Type> = params.iter().map(|p| bound.get(p).cloned().unwrap_or_else(|| Type::Custom(p.clone()))).collect();
        Some(substitute_params(&ret, &params, &args))
    }

    /// `sig` as this call uses it: the number its declared result type `T` is here, where the arguments make it one.
    pub(super) fn instantiated_signature(&self, sig: FunctionSignature, arguments: &[(Option<String>, &'ast Expression<'ast>)]) -> FunctionSignature {
        if !sig.return_type.as_ref().is_some_and(crate::analyzer::Analyzer::is_generic_type_param) {
            return sig;
        }
        let number = self.instantiated_return(&sig, arguments).filter(|t| numeric_base_of(t).is_some());
        FunctionSignature { return_type: number.or(sig.return_type), ..sig }
    }

    /// The path an expression spells when it names an item, not a value (`geo::BIG`, `geo.BIG`).
    fn item_path(&self, expr: &Expression<'ast>) -> Option<String> {
        let path = Self::extract_callee_name(expr)?;
        let root = path.split("::").next().unwrap_or(&path);
        (self.bound_var(root).is_none() && !self.analyzed.decl.parameters.iter().any(|p| p.name == root)).then_some(path)
    }

    /// The declared type of the constant an expression names, by its module (`geo::BIG`) or as this file knows it.
    fn constant_type(&self, expr: &Expression<'ast>) -> Option<Type> {
        let path = self.item_path(expr)?;
        let consts = &self.analyzed.module_const_types;
        let path = path.strip_prefix("crate::").unwrap_or(&path);
        let by_module = || {
            let mut segments = path.rsplitn(3, "::");
            let (name, module) = (segments.next()?, segments.next()?);
            consts.get(&format!("{module}::{name}"))
        };
        consts.get(path).or_else(by_module).cloned()
    }

    /// The static type of an expression built from parts that have one, where no declaration gives it as a whole.
    pub(super) fn composed_static_type(&self, expr: &Expression<'ast>) -> Option<Type> {
        let ty = match expr {
            Expression::Identifier { .. } => self.constant_type(expr)?,
            Expression::Unary { op: UnaryOp::Deref, operand, .. } => self.pointee(operand)?,
            // A clone is what it copies, also where no signature is in reach (`p.clone()` of a program's own struct).
            Expression::MethodCall { object, method, arguments, .. } if method == "clone" && arguments.is_empty() => strip_refs(&self.static_type(object)?).clone(),
            // `if p.at > 1 { p.at } else { 0 }`: the branches are values of one type, and one of them has a declared one.
            Expression::Block { statements, .. } => match statements.as_slice() {
                [Statement::If { then_block, else_block: Some(otherwise), .. }] => self.branch_type(then_block, otherwise)?,
                _ => return None,
            },
            Expression::Tuple { elements, .. } => Type::Tuple(elements.iter().map(|e| self.static_type(e)).collect::<Option<_>>()?),
            Expression::FieldAccess { object, field, .. } => match (strip_refs(&self.static_type(object).unwrap_or(Type::Infer)), field.parse::<usize>()) {
                (Type::Tuple(parts), Ok(i)) => parts.get(i)?.clone(),
                _ => self.constant_type(expr)?,
            },
            _ => return None,
        };
        Some(ty).filter(|t| !contains_unfixed(t))
    }

    /// The type two branches agree on. A branch that is more than its value may bind names of its own, so it is not read.
    fn branch_type(&self, then: &[&'ast Statement<'ast>], otherwise: &[&'ast Statement<'ast>]) -> Option<Type> {
        let value = |branch: &[&'ast Statement<'ast>]| match branch {
            [Statement::Expression { expr, .. }] => self.static_type(expr),
            [Statement::If { then_block, else_block: Some(otherwise), .. }] => self.branch_type(then_block, otherwise),
            _ => None,
        };
        match (value(then), value(otherwise)) {
            (Some(a), Some(b)) if strip_refs(&a) != strip_refs(&b) => None,
            (a, b) => a.or(b),
        }
    }

    /// What `*p` is: the value behind a reference or a smart pointer.
    fn pointee(&self, pointer: &Expression<'ast>) -> Option<Type> {
        match self.static_type(pointer)? {
            Type::Reference(x) | Type::MutableReference(x) => Some(*x),
            Type::Parameterized(n, args) if args.len() == 1 && POINTERS.contains(&n.as_str()) => args.into_iter().next(),
            _ => None,
        }
    }

    /// The types of the names a variant pattern binds, on a value of the enum's type: the `T` of `Has(T)` is `int` on a
    /// `Maybe<int>`.
    pub(super) fn record_variant_static_types(&mut self, variant: &str, binding: &EnumPatternBinding<'ast>, ty: &Type) {
        let Some(payload) = self.variant_payload_fields(variant) else { return };
        let bound: Vec<(String, Pattern<'ast>)> = match binding {
            EnumPatternBinding::Single(n) => vec![("0".to_string(), Pattern::Identifier(n.clone()))],
            EnumPatternBinding::Tuple(pats) => pats.iter().enumerate().map(|(i, p)| (i.to_string(), p.clone())).collect(),
            EnumPatternBinding::Struct(fields, _) => fields.clone(),
            EnumPatternBinding::None | EnumPatternBinding::Wildcard => return,
        };
        for (key, pattern) in bound {
            if let Some(t) = payload.get(&key).and_then(|declared| self.of_receiver(ty, declared)) {
                self.record_pattern_static_types(&pattern, &t);
            }
        }
    }

    /// A name whose value the walk had no type for has one now.
    pub(super) fn settle_binding(&mut self, v: ConstraintVar, ty: &Type) {
        if self.numeric_unmodelled.unknown_fields.contains(&v) && self.declare_number(v, Some(ty)) {
            self.numeric_unmodelled.unknown_fields.retain(|u| *u != v);
        }
    }

    /// `*b` of a `Box<int>` is the `int` in it, not the box. Returns whether the operand is such a pointer.
    pub(super) fn type_pointee(&mut self, pointer: &Expression<'ast>, result: ConstraintVar) -> bool {
        let boxed = matches!(self.static_type(pointer), Some(Type::Parameterized(n, args)) if args.len() == 1 && POINTERS.contains(&n.as_str()));
        if boxed {
            self.declare_number(result, self.pointee(pointer).as_ref());
        }
        boxed
    }

    /// `v` holds a value of type `ty`: a number has that width. Returns whether `ty` is a number's type.
    pub(super) fn declare_number(&mut self, v: ConstraintVar, ty: Option<&Type>) -> bool {
        let Some(base) = ty.and_then(numeric_base_of) else { return false };
        self.cs.add_because(Constraint::TypeIs(v, base.clone()), tagged("NUM-DECLARED"));
        emit_numeric_class_constraint(&mut self.cs, v, &base);
        true
    }

    /// `an_int + an_i32`: both widths are declared, so neither operand can take the other's. The backend widens the
    /// narrower one (a value is never cut to fit beside a smaller one).
    pub(super) fn note_mixed_operands(&mut self, op: &BinaryOp, left: &Expression<'ast>, right: &Expression<'ast>) {
        if !is_arithmetic_op(op) && !is_comparison_op(op) {
            return;
        }
        let width = |e: &Expression<'ast>| {
            let base = numeric_base_of(strip_refs(&self.static_type(e)?)).filter(crate::ir::solver::is_integer_type)?;
            Some((crate::ir::numeric_facts::conversion_key(e).filter(|(_, _, kind)| *kind != 0)?, base))
        };
        if let (Some(l), Some(r)) = (width(left), width(right)) {
            if l.1 != r.1 {
                self.mixed_operands.extend([l, r]);
            }
        }
    }

    /// `|x: int| ..`: the parameter has the type written on it. A type that is more than a name is not read here.
    pub(super) fn type_closure_parameter(&mut self, v: ConstraintVar, written: &str) {
        let ty = expand_aliases(&named_type(written), &self.analyzed.type_aliases);
        if self.declare_number(v, Some(&ty)) {
            self.var_static_types.insert(v, ty);
        } else {
            self.numeric_unmodelled.unknown_fields.push(v);
        }
    }

    /// `f(x)` where `f` is a closure held by a local (the argument is its parameter and the result is its body's value) or
    /// has a written function type (`for f in fns` with `fns: Vec<fn(int) -> int>`). Returns whether the call was typed this
    /// way.
    pub(super) fn call_local_closure(&mut self, function: &Expression<'ast>, callee: &str, arg_vars: &[ConstraintVar], result: ConstraintVar) -> bool {
        let Some(closure) = self.bound_var(callee) else { return false };
        if let Some(Type::FunctionPointer { params, return_type }) = self.static_type(function) {
            if params.len() == arg_vars.len() {
                for (ty, &arg) in params.iter().zip(arg_vars) {
                    self.declare_number(arg, Some(ty));
                }
                if let Some(ty) = return_type.filter(|ty| !self.declare_number(result, Some(ty))) {
                    self.cs.add_because(Constraint::TypeIs(result, self.base_of(&ty)), tagged("TY-CALL-RESULT"));
                }
                return true;
            }
        }
        if !self.local_closures.contains(&closure) {
            return false;
        }
        for (i, &arg) in arg_vars.iter().enumerate() {
            self.cs.add_because(Constraint::HasPart(closure, Part::Param(i as u8), arg), tagged("NUM-CLOSURE"));
        }
        self.cs.add_because(Constraint::HasPart(closure, Part::Ret, result), tagged("NUM-CLOSURE"));
        true
    }
}

/// The enum a variant pattern names (`Rule` of `Rule::Within { most }`): the type of a matched value that no declaration
/// spells, such as `self`.
pub(super) fn enum_of_variant(pattern: &Pattern<'_>) -> Option<Type> {
    let Pattern::EnumVariant(name, _) = pattern else { return None };
    name.rsplit_once("::").map(|(enum_name, _)| Type::Custom(enum_name.to_string()))
}

/// The type a bare name spells (`int`, `u8`, `Id`).
fn named_type(name: &str) -> Type {
    match name {
        "int" => Type::Int,
        "uint" => Type::Uint,
        "float" => Type::Float,
        other => Type::Custom(other.to_string()),
    }
}
