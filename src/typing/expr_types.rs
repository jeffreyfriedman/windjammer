//! The typer: gives every expression of a function body its static type (one front end, typed IR part 1: core types and
//! user declarations). Shadow only: nothing refuses or compiles from it yet, and what it cannot type it says so
//! ([`ValueType::Opaque`]), calls, closures and the parts of a pattern first of all, so the ratchet in `tests/ir_opaque_exprs_test.rs` can count what is left.
//!
//! This is the one recursive part: a statement holds expressions, and an expression can hold a block or a call with
//! arguments. It walks the body and asks the modules it uses what each form means; none of them asks back.
//!
//! Types flow both ways: a literal takes the type its context wants, and the numeric solver's widths ([`Solved`]) fix
//! what only a later use decides. For a read of a binding, a field or an element, [`Use`] says what the read does to it.

use super::declarations::Declarations;
use super::names::Names;
use super::operand_types::{arithmetic, join, literal, operator_method, Found};
use super::scope::Scopes;
use super::type_parameters::open;
use super::typed_body::{form, node_id, Solved, TypedBody, TypedExpr, Use};
use super::value_type::{opaque, Core, ValueType, Why};
use crate::parser::ast::core::{Expression, FunctionDecl, MatchArm, Pattern, Statement};
use crate::parser::ast::operators::{BinaryOp, CompoundOp, UnaryOp};
use crate::parser::ast::types::TypeParam;
use crate::parser::Type;

struct Typer<'a> {
    names: Names<'a>,
    solved: &'a Solved,
    scopes: Scopes<'a>,
    result: ValueType,
    /// What `break value` gives, per enclosing loop.
    loops: Vec<ValueType>,
    out: TypedBody,
}

/// Type every expression of `f` (declared in an `impl` with type parameters `outer`).
pub fn type_function(
    declarations: &Declarations,
    solved: &Solved,
    f: &FunctionDecl<'_>,
    outer: &[TypeParam],
) -> TypedBody {
    let (generics, owner) = declarations.context(f, outer);
    let mut t = Typer::new(declarations, solved);
    (t.names.generics, t.names.owner) = (generics, owner);
    t.result = f
        .return_type
        .as_ref()
        .map_or(ValueType::Unit, |r| t.names.read_type(r));
    t.function(f);
    t.out
}

/// Type the value of a constant declared as `ty`.
pub fn type_constant(declarations: &Declarations, ty: &Type, value: &Expression<'_>) -> TypedBody {
    let solved = Solved::default();
    let mut t = Typer::new(declarations, &solved);
    let want = t.names.read_type(ty);
    t.keep(value, Some(&want));
    t.out
}

impl<'a> Typer<'a> {
    fn new(declarations: &'a Declarations, solved: &'a Solved) -> Typer<'a> {
        Typer {
            names: Names {
                declarations,
                generics: Vec::new(),
                owner: None,
            },
            solved,
            scopes: Scopes::new(solved),
            result: ValueType::Unit,
            loops: Vec::new(),
            out: TypedBody::new(),
        }
    }

    fn function(&mut self, f: &FunctionDecl<'_>) {
        let kept = &self.solved.kept_by_caller;
        // In a trait's default method `self` is whatever type implements the trait.
        let receiver = self.names.owner.clone().unwrap_or(opaque(Why::Trait));
        self.scopes.define("self", receiver, !kept.contains("self"));
        for p in f.parameters.iter().filter(|p| p.name != "self") {
            let ty = self.names.read_type(&p.type_);
            let own = !kept.contains(&p.name);
            match &p.pattern {
                Some(pattern) => self.bind(pattern, &ty, own),
                None => self.scopes.define(&p.name, ty, own),
            }
        }
        let result = self.result.clone();
        self.block(&f.body, Some(&result));
    }

    /// Bind the name `pattern` gives to the whole value, or (when not `own`) to parts of a value that stays where it is.
    fn bind(&mut self, pattern: &Pattern<'_>, ty: &ValueType, own: bool) {
        if let Pattern::Identifier(n) | Pattern::MutBinding(n) = pattern {
            let bare_variant = self.names.declarations.variant(n);
            // A bare variant (`Red =>`) binds nothing.
            if !bare_variant.is_some_and(|(e, _)| matches!(ty, ValueType::User(t, _) if t == e)) {
                self.scopes.define(n, ty.clone(), own);
            }
        }
    }

    // ---- statements

    /// The value of a block: its last expression's, or nothing.
    fn block(&mut self, body: &[&Statement<'_>], want: Option<&ValueType>) -> Found {
        self.scopes.enter();
        let mut value = Found::from(ValueType::Unit);
        let mut ends = false;
        for (i, s) in body.iter().enumerate() {
            let last = i + 1 == body.len();
            value = self.statement(s, want.filter(|_| last), last);
            ends |= value.ty == ValueType::Never;
        }
        self.scopes.leave();
        if ends {
            ValueType::Never.into()
        } else {
            value
        }
    }

    fn statement(&mut self, s: &Statement<'_>, want: Option<&ValueType>, last: bool) -> Found {
        match s {
            Statement::Let {
                pattern,
                type_,
                value,
                else_block,
                ..
            } => {
                self.let_statement(pattern, type_.as_ref(), value);
                if let Some(b) = else_block {
                    self.block(b, None);
                }
            }
            Statement::Const {
                name, type_, value, ..
            }
            | Statement::Static {
                name, type_, value, ..
            } => {
                let ty = self.names.read_type(type_);
                self.keep(value, Some(&ty));
                self.scopes.define(name, ty, true);
            }
            Statement::Assignment {
                target,
                value,
                compound_op,
                ..
            } => {
                let slot = self.place(target, Use::Changed);
                let given = match compound_op {
                    None => self.keep(value, Some(&slot)),
                    // A shift count has a width of its own.
                    Some(CompoundOp::Shl | CompoundOp::Shr) => ValueType::Never.into(),
                    Some(_) => self.look(value, Some(&slot)),
                };
                if given.ty == ValueType::Never {
                    self.look(value, None);
                }
            }
            Statement::Return { value, .. } => {
                let result = self.result.clone();
                if let Some(v) = value {
                    self.keep(v, Some(&result));
                }
                return ValueType::Never.into();
            }
            Statement::Expression { expr, .. } if last => {
                return self.keep(expr, want.filter(|w| **w != ValueType::Unit))
            }
            Statement::Expression { expr, .. } => {
                let ty = self.look(expr, None).ty;
                return if ty == ValueType::Never {
                    ty.into()
                } else {
                    ValueType::Unit.into()
                };
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.look(condition, Some(&ValueType::Bool));
                let Some(no) = else_block else {
                    return self.block(then_block, None).unit();
                };
                return self.branches(2, want, &mut |t, i, want| {
                    t.block(if i == 0 { then_block } else { no }, want)
                });
            }
            Statement::Match { value, arms, .. } => return self.match_statement(value, arms, want),
            Statement::For {
                pattern,
                iterable,
                body,
                ..
            } => {
                let items = self.look(iterable, None).ty;
                self.scopes.enter();
                self.bind(pattern, &items.element(), false);
                self.loops.push(ValueType::Unit);
                self.block(body, None);
                self.loops.pop();
                self.scopes.leave();
            }
            Statement::Loop { body, .. } => {
                self.loops.push(ValueType::Never);
                self.block(body, None);
                return self.loops.pop().expect("the loop just opened").into();
            }
            Statement::While {
                condition, body, ..
            } => {
                self.look(condition, Some(&ValueType::Bool));
                self.loops.push(ValueType::Unit);
                self.block(body, None);
                self.loops.pop();
            }
            Statement::Defer { statement, .. } => drop(self.statement(statement, None, false)),
            Statement::Break { value, .. } => {
                let ty = match value {
                    Some(v) => self.keep(v, None).ty,
                    None => ValueType::Unit,
                };
                if let Some(l) = self.loops.last_mut() {
                    *l = l.merge(&ty).unwrap_or(opaque(Why::Mismatch));
                }
                return ValueType::Never.into();
            }
            Statement::Continue { .. } => return ValueType::Never.into(),
            Statement::Use { .. } => {}
        }
        ValueType::Unit.into()
    }

    fn let_statement(
        &mut self,
        pattern: &Pattern<'_>,
        annotation: Option<&Type>,
        value: &Expression<'_>,
    ) {
        let declared = annotation.map(|t| self.names.read_type(t));
        // `let mut n = 0` has the width its uses gave it, which the solver has by name.
        let solved = match pattern {
            Pattern::Identifier(n) | Pattern::MutBinding(n) => {
                self.solved.locals.get(n).filter(|t| t.is_number()).cloned()
            }
            _ => None,
        };
        let want = declared.or(solved.clone());
        let found = self.keep(value, want.as_ref()).ty;
        let ty = match (&want, solved) {
            // An index value stored in a local of another width (`let n: int = v.len()`).
            (_, Some(w)) if found.is_number() => w,
            (Some(w), _) => w.merge(&found).unwrap_or_else(|| w.clone()),
            (None, _) => found,
        };
        self.bind(pattern, &ty, true);
    }

    fn match_statement(
        &mut self,
        value: &Expression<'_>,
        arms: &[MatchArm<'_>],
        want: Option<&ValueType>,
    ) -> Found {
        let on = self.look(value, None).ty;
        self.branches(arms.len(), want, &mut |t, i, want| {
            let arm = &arms[i];
            t.scopes.enter();
            t.bind(&arm.pattern, &on, false);
            if let Some(g) = arm.guard {
                t.look(g, Some(&ValueType::Bool));
            }
            let v = t.keep(arm.body, want);
            t.scopes.leave();
            v
        })
    }

    /// The value of a choice between `n` branches. When one branch says what another leaves open (`None` beside
    /// `Some(3)`, a literal beside a typed number), they are typed again with that type wanted.
    fn branches(
        &mut self,
        n: usize,
        want: Option<&ValueType>,
        branch: &mut dyn FnMut(&mut Self, usize, Option<&ValueType>) -> Found,
    ) -> Found {
        let found: Vec<Found> = (0..n).map(|i| branch(self, i, want)).collect();
        let open = found.iter().any(Found::is_open);
        let Some(all) = found.into_iter().reduce(join) else {
            return ValueType::Never.into();
        };
        if want.is_none()
            && open
            && !all.default
            && all.ty.opaque().is_none()
            && all.ty != ValueType::Unit
        {
            (0..n).for_each(|i| drop(branch(self, i, Some(&all.ty))));
        }
        all
    }

    // ---- expressions

    /// `e` where its value is only read (an operand, a condition, a receiver).
    fn look(&mut self, e: &Expression<'_>, want: Option<&ValueType>) -> Found {
        self.expression(e, want, Some(Use::Shared))
    }

    /// `e` where its value is stored or handed on.
    fn keep(&mut self, e: &Expression<'_>, want: Option<&ValueType>) -> Found {
        self.expression(e, want, Some(Use::Moved))
    }

    fn place(&mut self, e: &Expression<'_>, usage: Use) -> ValueType {
        self.expression(e, None, Some(usage)).ty
    }

    fn expression(
        &mut self,
        e: &Expression<'_>,
        want: Option<&ValueType>,
        usage: Option<Use>,
    ) -> Found {
        let found = self.infer(e, want, usage);
        let place = matches!(
            e,
            Expression::Identifier { .. }
                | Expression::FieldAccess { .. }
                | Expression::Index { .. }
        ) && !matches!(found.ty, ValueType::Name | ValueType::Function { .. });
        let id = node_id(e);
        let usage = usage.filter(|_| place).and_then(|u| {
            if u == Use::Moved {
                self.taken(e, id, &found.ty)
            } else {
                Some(u)
            }
        });
        let location = e.location();
        let at = location.as_ref().map(|l| (l.line, l.column));
        let converted_to = at
            .and_then(|at| self.solved.conversions.get(&at))
            .filter(|t| found.ty == ValueType::INDEX && **t != found.ty)
            .cloned();
        self.out.insert(
            id,
            TypedExpr {
                form: form(e),
                location,
                ty: found.ty.clone(),
                converted_to,
                usage,
            },
        );
        found
    }

    /// What storing or handing on the value of the place `e` does: a plain value is copied; a binding's own value moves
    /// at its last read and is copied before that; `None` when that is a fact of a larger value (see [`Binding::own`]).
    fn taken(&self, e: &Expression<'_>, id: usize, ty: &ValueType) -> Option<Use> {
        if ty.is_plain() || self.solved.copies.contains(&id) {
            return Some(Use::Copied);
        }
        match e {
            // An element cannot leave its list with an index.
            Expression::Index { .. } => Some(Use::Copied),
            Expression::Identifier { name, .. } if self.scopes.owns(name) => {
                Some(if self.solved.last_reads.contains(&id) {
                    Use::Moved
                } else {
                    Use::Copied
                })
            }
            _ => None,
        }
    }

    fn infer(&mut self, e: &Expression<'_>, want: Option<&ValueType>, usage: Option<Use>) -> Found {
        let at = e.location().map(|l| (l.line, l.column));
        match e {
            Expression::Literal { value, .. } => {
                literal(value, at.and_then(|at| self.solved.literals.get(&at)), want)
            }
            Expression::Identifier { name, .. } => {
                let local = self.scopes.read(name, at);
                local.unwrap_or_else(|| self.names.value(name, want)).into()
            }
            Expression::Binary {
                left, op, right, ..
            } => self.binary(left, *op, right, want),
            Expression::Unary { op, operand, .. } => match op {
                UnaryOp::MutRef => self.place(operand, Use::Changed).into(),
                UnaryOp::Ref => self.look(operand, want),
                UnaryOp::Deref => self.expression(operand, want, usage),
                UnaryOp::Not | UnaryOp::Neg => {
                    let v = self.look(operand, want);
                    match &v.ty {
                        ValueType::User(..) => {
                            let method = if *op == UnaryOp::Not { "not" } else { "neg" };
                            self.names.declarations.operator(&v.ty, method).into()
                        }
                        _ => v,
                    }
                }
            },
            Expression::Call { .. }
            | Expression::MethodCall { .. }
            | Expression::Closure { .. }
            | Expression::MacroInvocation { .. }
            | Expression::Select { .. } => self.untyped(e).into(),
            Expression::FieldAccess { object, field, .. } => {
                self.field(object, field, want, usage).into()
            }
            Expression::StructLiteral { name, fields, .. } => {
                self.struct_literal(name, fields).into()
            }
            Expression::MapLiteral { pairs, .. } => self.map_literal(pairs, want).into(),
            Expression::Range { start, end, .. } => {
                let want = match want {
                    Some(ValueType::Range(t)) => Some((**t).clone()),
                    _ => None,
                };
                let (a, _) = self.same(start, end, want.as_ref());
                Found {
                    ty: ValueType::Range(Box::new(a.ty)),
                    default: a.default,
                }
            }
            Expression::Cast { expr, type_, .. } => {
                self.look(expr, None);
                self.names.read_type(type_).into()
            }
            Expression::Index { object, index, .. } => self.index(object, index, usage).into(),
            Expression::Tuple { elements, .. } => {
                let wants: &[ValueType] = match want {
                    Some(ValueType::Tuple(ts)) => ts,
                    _ => &[],
                };
                let found: Vec<Found> = elements
                    .iter()
                    .enumerate()
                    .map(|(i, x)| self.keep(x, wants.get(i)))
                    .collect();
                let default = found.iter().any(|f| f.default);
                let ty = if found.is_empty() {
                    ValueType::Unit
                } else {
                    ValueType::Tuple(found.into_iter().map(|f| f.ty).collect())
                };
                Found { ty, default }
            }
            Expression::Array { elements, .. } => self.list(elements, want),
            Expression::TryOp { expr, .. } => match self.look(expr, None).ty {
                ValueType::Outcome(t, _) | ValueType::Optional(t) => *t,
                other => opaque(other.opaque().unwrap_or(Why::NoRule)),
            }
            .into(),
            Expression::Await { expr, .. } => match self.look(expr, None).ty {
                ValueType::Core(Core::Task, ts) if ts.len() == 1 => ts[0].clone(),
                value => value,
            }
            .into(),
            Expression::AsyncCall { expr, .. } | Expression::SpawnCall { expr, .. } => {
                ValueType::Core(Core::Task, vec![self.keep(expr, None).ty]).into()
            }
            Expression::Scope { body, .. } => self.keep(body, want),
            Expression::Block { statements, .. } => self.block(statements, want),
        }
    }

    /// Both operands of an operator that takes two values of one type: a literal takes the other side's type.
    fn same(
        &mut self,
        a: &Expression<'_>,
        b: &Expression<'_>,
        want: Option<&ValueType>,
    ) -> (Found, Found) {
        let left = self.look(a, want);
        let right = self.look(b, if left.default { want } else { Some(&left.ty) });
        if left.default && !right.default {
            return (self.look(a, Some(&right.ty)), right);
        }
        (left, right)
    }

    fn binary(
        &mut self,
        left: &Expression<'_>,
        op: BinaryOp,
        right: &Expression<'_>,
        want: Option<&ValueType>,
    ) -> Found {
        use BinaryOp::*;
        match op {
            And | Or => {
                self.look(left, Some(&ValueType::Bool));
                self.look(right, Some(&ValueType::Bool));
                ValueType::Bool.into()
            }
            Eq | Ne | Lt | Le | Gt | Ge => {
                self.same(left, right, None);
                ValueType::Bool.into()
            }
            Shl | Shr => {
                let v = self.look(left, want);
                self.look(right, None);
                v
            }
            Add | Sub | Mul | Div | Mod | BitAnd | BitOr | BitXor => {
                let (a, b) = self.same(left, right, want.filter(|w| w.is_number()));
                match (&a.ty, operator_method(op)) {
                    (ValueType::User(..), Some(method)) => {
                        self.names.declarations.operator(&a.ty, method).into()
                    }
                    _ => arithmetic(a, b),
                }
            }
        }
    }

    fn list(&mut self, elements: &[&Expression<'_>], want: Option<&ValueType>) -> Found {
        let slot = match want {
            Some(w @ (ValueType::List(_) | ValueType::FixedList(..) | ValueType::Core(..))) => {
                Some(w.element())
            }
            _ => None,
        };
        let mut all = Found {
            ty: slot.clone().unwrap_or(opaque(Why::Unfixed)),
            default: false,
        };
        for x in elements {
            let v = self.keep(x, Some(&all.ty));
            all = if all.ty.opaque().is_some() {
                Found {
                    ty: all.ty.merge(&v.ty).unwrap_or(all.ty),
                    default: v.default,
                }
            } else {
                join(all, v)
            };
        }
        let ty = match want {
            Some(ValueType::FixedList(_, n)) => ValueType::FixedList(Box::new(all.ty), *n),
            _ => ValueType::List(Box::new(all.ty)),
        };
        Found {
            ty,
            default: all.default,
        }
    }

    fn map_literal(
        &mut self,
        pairs: &[(&Expression<'_>, &Expression<'_>)],
        want: Option<&ValueType>,
    ) -> ValueType {
        let (core, mut k, mut v) = match want {
            Some(ValueType::Core(c @ (Core::Map | Core::SortedMap), args)) if args.len() == 2 => {
                (*c, args[0].clone(), args[1].clone())
            }
            _ => (Core::Map, opaque(Why::Unfixed), opaque(Why::Unfixed)),
        };
        for (a, b) in pairs {
            let (x, y) = (self.keep(a, Some(&k)).ty, self.keep(b, Some(&v)).ty);
            k = k.merge(&x).unwrap_or(k);
            v = v.merge(&y).unwrap_or(v);
        }
        ValueType::Core(core, vec![k, v])
    }

    fn index(
        &mut self,
        object: &Expression<'_>,
        index: &Expression<'_>,
        usage: Option<Use>,
    ) -> ValueType {
        let usage = if usage == Some(Use::Changed) {
            Use::Changed
        } else {
            Use::Shared
        };
        let on = self.place(object, usage);
        match &on {
            ValueType::Core(Core::Map | Core::SortedMap, args) if args.len() == 2 => {
                self.look(index, Some(&args[0]));
                args[1].clone()
            }
            _ => {
                let i = self.look(index, Some(&ValueType::INDEX)).ty;
                match (&on, i) {
                    (ValueType::Text | ValueType::List(_), ValueType::Range(_)) => on,
                    (ValueType::User(..), _) => self.names.declarations.operator(&on, "index"),
                    _ => on.element(),
                }
            }
        }
    }

    fn field(
        &mut self,
        object: &Expression<'_>,
        field: &str,
        want: Option<&ValueType>,
        usage: Option<Use>,
    ) -> ValueType {
        // `Shape.Empty`, `module.CONST`: a path, unless a local has the name.
        if let Some(path) = self.path(object) {
            self.place(object, Use::Shared);
            return self.names.value(&format!("{path}::{field}"), want);
        }
        // Taking a field out of a value takes it apart; changing one changes the whole.
        let on = self
            .expression(
                object,
                None,
                usage.map(|u| if u == Use::Changed { u } else { Use::Shared }),
            )
            .ty;
        match &on {
            ValueType::Tuple(ts) => field
                .parse::<usize>()
                .ok()
                .and_then(|i| ts.get(i).cloned())
                .unwrap_or(opaque(Why::Undeclared)),
            ValueType::User(name, _) => self
                .names
                .declarations
                .fields(name)
                .and_then(|f| f.field(&on, field))
                .unwrap_or(opaque(Why::Undeclared)),
            other => opaque(other.opaque().unwrap_or(Why::Undeclared)),
        }
    }

    /// The path `e` spells, when it names a module or a type and not a value.
    fn path(&self, e: &Expression<'_>) -> Option<String> {
        match e {
            Expression::Identifier { name, .. } => {
                let value = self.scopes.has(name)
                    || self.names.declarations.values.contains_key(name)
                    || !self.names.is_path(name);
                (!value).then(|| self.names.declared_name(name))
            }
            Expression::FieldAccess { object, field, .. } => {
                let path = format!("{}::{field}", self.path(object)?);
                self.names.is_path(&path).then_some(path)
            }
            _ => None,
        }
    }

    fn struct_literal(&mut self, name: &str, fields: &[(String, &Expression<'_>)]) -> ValueType {
        let name = self.names.declared_name(name);
        let d = self.names.declarations;
        let Some(declared) = d.fields(&name) else {
            fields.iter().for_each(|(_, v)| drop(self.keep(v, None)));
            return self.names.read_type(&Type::Custom(name));
        };
        let made = match d.variant(&name) {
            Some((e, _)) => e,
            None => name.rsplit([':', '.']).next().unwrap_or(&name),
        };
        let given = fields.iter().map(|(n, _)| n.as_str());
        let made = declared.literal(made, given);
        let bound = open(&made.generics);
        for (slot, (_, v)) in made.params.iter().zip(fields) {
            self.keep(v, Some(&slot.substitute(&bound)));
        }
        made.result.substitute(&bound)
    }

    /// A form that has no rule yet: its parts are typed on their own.
    fn untyped(&mut self, e: &Expression<'_>) -> ValueType {
        let parts: Vec<&Expression<'_>> = match e {
            Expression::Call {
                function,
                arguments,
                ..
            } => std::iter::once(*function)
                .chain(arguments.iter().map(|(_, a)| *a))
                .collect(),
            Expression::MethodCall {
                object, arguments, ..
            } => std::iter::once(*object)
                .chain(arguments.iter().map(|(_, a)| *a))
                .collect(),
            Expression::Closure { body, .. } => vec![*body],
            Expression::MacroInvocation { args, .. } => args.to_vec(),
            Expression::Select { arms, .. } => arms
                .iter()
                .flat_map(|a| a.source.into_iter().chain([a.body]))
                .collect(),
            _ => Vec::new(),
        };
        for part in parts {
            self.expression(part, None, None);
        }
        opaque(Why::NoRule)
    }
}
