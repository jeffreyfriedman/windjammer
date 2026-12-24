//! Static dispatch through type parameters (`T::new()`, `T::default()`, `T::MAX`).
//!
//! Generics are otherwise erased. For the body of a generic function the interpreter keeps
//! a table `T -> concrete type`, bound at call time from (in priority order) an explicit
//! turbofish, the runtime types of the arguments, and the expected type of the call
//! (`let s: Sq = make()`, a function's declared return type). A parameter that none of
//! these determines stays unbound, and using it is a located `unsupported` error.

use super::engine::Interpreter;
use super::int::IntTy;
use super::value::*;
use crate::parser::Type;
use std::rc::Rc;

pub(crate) type Bindings = Vec<(Rc<str>, Option<Type>)>;

/// The static type a runtime value stands for, when it can be read off the value.
pub(crate) fn value_type(v: &Value) -> Option<Type> {
    Some(match v {
        Value::Int(_, IntTy::Lit) => Type::Int32,
        Value::Int(_, t) => Type::Custom(t.name().to_string()),
        Value::Float(_, FloatTy::F32) => Type::Custom("f32".into()),
        Value::Float(..) => Type::Custom("f64".into()),
        Value::Bool(_) => Type::Bool,
        Value::Char(_) => Type::Custom("char".into()),
        Value::Str(_) => Type::String,
        Value::Struct(s) => Type::Custom(s.name.to_string()),
        Value::Enum(e) => match &*e.ty {
            "Option" | "Result" | "Ordering" => return None,
            n => Type::Custom(n.to_string()),
        },
        Value::Vec(x) => Type::Vec(Box::new(value_type(x.first()?)?)),
        Value::Ref(p) => return value_type(&p.read().ok()?),
        _ => return None,
    })
}

/// `(base name, type arguments)` of a type, normalizing the parser's several spellings.
fn shape(t: &Type) -> Option<(String, Vec<&Type>)> {
    Some(match t {
        Type::Reference(i) | Type::MutableReference(i) => return shape(i),
        Type::Vec(e) | Type::Array(e, _) => ("Vec".into(), vec![&**e]),
        Type::Option(e) => ("Option".into(), vec![&**e]),
        Type::Result(a, b) => ("Result".into(), vec![&**a, &**b]),
        Type::Tuple(ts) => ("()".into(), ts.iter().collect()),
        Type::Parameterized(n, a) => (n.rsplit("::").next().unwrap_or(n).to_string(), a.iter().collect()),
        Type::Custom(n) | Type::Generic(n) => (n.clone(), vec![]),
        Type::String => ("String".into(), vec![]),
        _ => return None,
    })
}

fn strip_ref(t: &Type) -> &Type {
    match t {
        Type::Reference(i) | Type::MutableReference(i) => strip_ref(i),
        other => other,
    }
}

/// Bind the parameters named in `params` by matching `pat` against `actual`.
pub(crate) fn unify(pat: &Type, actual: &Type, params: &[String], out: &mut Bindings) {
    let pat = strip_ref(pat);
    let actual = strip_ref(actual);
    if let Some((n, args)) = shape(pat) {
        if args.is_empty() && params.contains(&n) {
            if let Some(slot) = out.iter_mut().find(|(k, _)| **k == *n) {
                if slot.1.is_none() {
                    slot.1 = Some(actual.clone());
                }
            }
            return;
        }
        if let Some((an, aargs)) = shape(actual) {
            if an == n && args.len() == aargs.len() {
                for (p, a) in args.into_iter().zip(aargs) {
                    unify(p, a, params, out);
                }
            }
        }
    }
}

/// Replace bound parameters inside `t`.
pub(crate) fn subst(t: &Type, b: &Bindings) -> Type {
    let lookup = |n: &str| b.iter().find(|(k, _)| &**k == n).and_then(|(_, v)| v.clone());
    match t {
        Type::Generic(n) | Type::Custom(n) => lookup(n).unwrap_or_else(|| t.clone()),
        Type::Vec(e) => Type::Vec(Box::new(subst(e, b))),
        Type::Option(e) => Type::Option(Box::new(subst(e, b))),
        Type::Result(a, c) => Type::Result(Box::new(subst(a, b)), Box::new(subst(c, b))),
        Type::Reference(i) => Type::Reference(Box::new(subst(i, b))),
        Type::MutableReference(i) => Type::MutableReference(Box::new(subst(i, b))),
        Type::Tuple(ts) => Type::Tuple(ts.iter().map(|x| subst(x, b)).collect()),
        Type::Parameterized(n, a) => Type::Parameterized(n.clone(), a.iter().map(|x| subst(x, b)).collect()),
        other => other.clone(),
    }
}

impl Interpreter {
    /// Bindings for a call: explicit type arguments, then the expected result type.
    pub(crate) fn initial_bindings(&self, params: &[String], targs: &[Type], expected: Option<(&Type, &Type)>) -> Bindings {
        let mut out: Bindings = params.iter().map(|p| (Rc::from(p.as_str()), None)).collect();
        // an explicit turbofish names the function's own parameters, which come last
        let own = params.len().saturating_sub(targs.len());
        for (i, t) in targs.iter().enumerate() {
            if let Some(slot) = out.get_mut(own + i) {
                slot.1 = Some(t.clone());
            }
        }
        if let Some((ret, want)) = expected {
            unify(ret, want, params, &mut out);
        }
        out
    }

    /// Infer still-unbound parameters from an argument value.
    pub(crate) fn bind_from_arg(&mut self, declared: &Type, v: &Value) {
        if self.scope.tparams.iter().all(|(_, b)| b.is_some()) {
            return;
        }
        let Some(actual) = value_type(v) else { return };
        let names: Vec<String> = self.scope.tparams.iter().map(|(n, _)| n.to_string()).collect();
        unify(declared, &actual, &names, &mut self.scope.tparams);
    }

    /// If `first` names a type parameter of the running function, its concrete type
    /// (`Err` when the parameter exists but was not inferable).
    pub(crate) fn tparam(&self, first: &str) -> Option<Result<&Type, ()>> {
        self.scope.tparams.iter().find(|(n, _)| &**n == first).map(|(_, t)| t.as_ref().ok_or(()))
    }

    /// Remember the expected type of the next evaluation of call expression `e`.
    pub(crate) fn expect_type_of(&mut self, e: &'static crate::parser::Expression<'static>, t: &Type) {
        use crate::parser::Expression::{Call, MethodCall};
        if matches!(e, Call { .. } | MethodCall { .. }) {
            let t = subst(t, &self.scope.tparams);
            self.expected = Some((e as *const _ as usize, t));
        } else if let Some(call) = typed_parse_source(e) {
            // `let x: T = json.parse_string(s)?` / `let x: T = match json.parse_string(s) { Ok(v) => v, .. }`:
            // the declared type is the success type of the parse call.
            self.expect_type_of(call, t);
        }
    }

    /// Is the result type of builtin method `method` picked by its destination when no turbofish names it? `x.into()`
    /// (which `From` impl) and `xs.sum()` (Rust's `Sum<A> for S`: an empty `let s: f32 = xs.sum()` is the f32 start
    /// value `-0.0`, not an untyped integer zero).
    pub(crate) fn typed_by_destination(method: &str) -> bool {
        matches!(method, "into" | "sum")
    }

    pub(crate) fn take_expected(&mut self, e: &'static crate::parser::Expression<'static>) -> Option<Type> {
        match &self.expected {
            Some((p, _)) if *p == e as *const _ as usize => self.expected.take().map(|(_, t)| t),
            _ => None,
        }
    }
}

/// Name used to look up associated items of a concrete type (`Sq::new`, `i32::default`).
pub(crate) fn concrete_base(t: &Type) -> String {
    match t {
        Type::Int => "i64".into(),
        Type::Int32 => "i32".into(),
        Type::Uint => "u64".into(),
        Type::Float => "f64".into(),
        Type::Bool => "bool".into(),
        Type::String => "String".into(),
        Type::Vec(_) => "Vec".into(),
        Type::Option(_) => "Option".into(),
        other => match shape(other) {
            Some((n, _)) => super::register::base_type_name(&n),
            None => "?".into(),
        },
    }
}

impl Interpreter {
    /// A function whose last statement is a call gets the (substituted) declared return type as its expectation.
    pub(crate) fn expect_tail_type(&mut self, f: &Rc<super::engine::FuncDef>) {
        if let (Some(ret), Some(crate::parser::Statement::Expression { expr, .. })) = (f.ret, f.body.last()) {
            self.expect_type_of(expr, ret);
        }
    }
}

/// The `parse_string` call under a `?` or an `Ok(v) => v` match, whose target type comes from the
/// enclosing `let` annotation (compiled code infers it; the interpreter needs it handed over).
pub(crate) fn typed_parse_source(e: &'static crate::parser::Expression<'static>) -> Option<&'static crate::parser::Expression<'static>> {
    use crate::parser::{Expression as E, Pattern};
    fn is_parse(e: &crate::parser::Expression<'_>) -> bool {
        match e {
            E::MethodCall { method, .. } => method == "parse_string",
            E::Call { function, .. } => match function {
                E::Identifier { name, .. } => name.ends_with("parse_string"),
                E::FieldAccess { field, .. } => field == "parse_string",
                _ => false,
            },
            _ => false,
        }
    }
    match e {
        E::TryOp { expr, .. } if is_parse(expr) => Some(*expr),
        E::Block { statements, .. } => {
            let [crate::parser::Statement::Match { value, arms, .. }] = statements.as_slice() else { return None };
            if !is_parse(value) {
                return None;
            }
            let passes_ok = arms.iter().any(|a| match (&a.pattern, a.body) {
                (Pattern::EnumVariant(name, crate::parser::EnumPatternBinding::Single(bound)), E::Identifier { name: body, .. }) => {
                    name == "Ok" && bound == body
                }
                _ => false,
            });
            if passes_ok { Some(*value) } else { None }
        }
        _ => None,
    }
}

/// First call `f(.., name, ..)` in `e` where `name` is passed as a plain argument: `(f, argument index)`.
fn first_call_taking(e: &'static crate::parser::Expression<'static>, name: &str) -> Option<(String, usize)> {
    use crate::parser::Expression as E;
    match e {
        E::Call { function, arguments, .. } => {
            if let E::Identifier { name: f, .. } = function {
                if let Some(i) = arguments.iter().position(|(_, a)| matches!(a, E::Identifier { name: n, .. } if n == name)) {
                    return Some((f.clone(), i));
                }
            }
            arguments.iter().find_map(|(_, a)| first_call_taking(a, name))
        }
        E::MethodCall { object, arguments, .. } => {
            first_call_taking(object, name).or_else(|| arguments.iter().find_map(|(_, a)| first_call_taking(a, name)))
        }
        E::Binary { left, right, .. } => first_call_taking(left, name).or_else(|| first_call_taking(right, name)),
        E::Unary { operand, .. } => first_call_taking(operand, name),
        E::TryOp { expr, .. } => first_call_taking(expr, name),
        E::Block { statements, .. } => statements.iter().find_map(|s| stmt_call_taking(s, name)),
        _ => None,
    }
}

fn stmt_call_taking(s: &'static crate::parser::Statement<'static>, name: &str) -> Option<(String, usize)> {
    use crate::parser::Statement as S;
    match s {
        S::Expression { expr, .. } => first_call_taking(expr, name),
        S::Let { value, .. } => first_call_taking(value, name),
        S::Return { value: Some(v), .. } => first_call_taking(v, name),
        S::Assignment { value, .. } => first_call_taking(value, name),
        S::If { condition, then_block, else_block, .. } => first_call_taking(condition, name)
            .or_else(|| then_block.iter().find_map(|s| stmt_call_taking(s, name)))
            .or_else(|| else_block.iter().flatten().find_map(|s| stmt_call_taking(s, name))),
        _ => None,
    }
}

impl Interpreter {
    /// Target type of an un-annotated `let name = <json parse>`: the declared type of the formal that
    /// `name` is first passed to in the statements that follow (`to_draft(payload)` -> `Payload`).
    pub(crate) fn type_from_later_use(&mut self, name: &str, rest: &[&'static crate::parser::Statement<'static>]) -> Option<Type> {
        let (f, idx) = rest.iter().find_map(|s| stmt_call_taking(s, name))?;
        let module = self.scope.module;
        match self.resolve_in(module, &[f.as_str()]).ok()?? {
            super::call::Resolved::Func(fd) => {
                let user: Vec<&crate::parser::Parameter<'static>> = fd.params.iter().filter(|p| p.name != "self").collect();
                user.get(idx).map(|p| p.type_.clone())
            }
            _ => None,
        }
    }
}
