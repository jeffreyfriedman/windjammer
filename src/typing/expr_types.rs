//! The typer: gives every expression of a function body its static type (one front end, typed IR part 1: core types and
//! user declarations). Shadow only: nothing refuses or compiles from it yet, and what it cannot type it says so
//! ([`ValueType::Opaque`]), so the ratchet in `tests/ir_opaque_exprs_test.rs` can count what is left.
//!
//! This is the one recursive part: a statement holds expressions, and an expression can hold a block or a call with
//! arguments. It walks the body and asks the modules it uses what each form means; none of them asks back.
//!
//! Types flow both ways: a literal takes the type its context wants, and the numeric solver's widths ([`Solved`]) fix
//! what only a later use decides. For a read of a binding, a field or an element, [`Use`] says what the read does to it.

use super::core_surface::CoreSurface;
use super::declarations::Declarations;
use super::names::Names;
use super::operand_types::{arithmetic, join, literal, operator_method, Found};
use super::pattern_types::{closure_parameter, names_of};
use super::scope::Scopes;
use super::signature::{Call, Signature};
use super::typed_body::{form, node_id, ParamUses, Solved, TypedBody, TypedExpr, Use};
use super::value_type::{opaque, Core, ValueType, Why, Wrapper};
use crate::intrinsics::Intrinsic;
use crate::parser::ast::core::{
    Expression, FunctionDecl, MatchArm, Pattern, SelectArm, SelectKind, Statement,
};
use crate::parser::ast::operators::{BinaryOp, CompoundOp, UnaryOp};
use crate::parser::ast::types::TypeParam;
use crate::parser::optional_chain::OPT_CHAIN;
use crate::parser::Type;

type Arguments<'e, 'ast> = [(Option<String>, &'e Expression<'ast>)];

/// A method call as written: `object.method::<turbofish>(arguments)`.
struct MethodCall<'e, 'ast> {
    object: &'e Expression<'ast>,
    method: &'e str,
    turbofish: &'e [Type],
    arguments: &'e Arguments<'e, 'ast>,
}

struct Typer<'a> {
    names: Names<'a>,
    uses: &'a ParamUses,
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
    core: &CoreSurface,
    uses: &ParamUses,
    solved: &Solved,
    f: &FunctionDecl<'_>,
    outer: &[TypeParam],
) -> TypedBody {
    let (generics, owner) = declarations.context(f, outer);
    let mut t = Typer::new(declarations, core, uses, solved);
    (t.names.generics, t.names.owner) = (generics, owner);
    t.result = f
        .return_type
        .as_ref()
        .map_or(ValueType::Unit, |r| t.names.read_type(r));
    // A pass that learns what a use fixes in an earlier `let` is followed by one that knows it from the start.
    for _ in 0..4 {
        let known = t.scopes.refinements();
        t.function(f);
        if t.scopes.refinements() == known {
            break;
        }
    }
    t.out
}

/// Type the value of a constant declared as `ty`.
pub fn type_constant(
    declarations: &Declarations,
    core: &CoreSurface,
    uses: &ParamUses,
    ty: &Type,
    value: &Expression<'_>,
) -> TypedBody {
    let solved = Solved::default();
    let mut t = Typer::new(declarations, core, uses, &solved);
    let want = t.names.read_type(ty);
    t.keep(value, Some(&want));
    t.out
}

impl<'a> Typer<'a> {
    fn new(
        declarations: &'a Declarations,
        core: &'a CoreSurface,
        uses: &'a ParamUses,
        solved: &'a Solved,
    ) -> Typer<'a> {
        Typer {
            names: Names {
                declarations,
                core,
                generics: Vec::new(),
                owner: None,
            },
            uses,
            solved,
            scopes: Scopes::new(solved),
            result: ValueType::Unit,
            loops: Vec::new(),
            out: TypedBody::new(),
        }
    }

    fn function(&mut self, f: &FunctionDecl<'_>) {
        self.scopes.restart();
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

    /// Bind the names of `pattern` to a value, or (when not `own`) to parts of a value that stays where it is.
    fn bind(&mut self, pattern: &Pattern<'_>, ty: &ValueType, own: bool) {
        for (n, t) in names_of(pattern, ty, self.names.declarations) {
            self.scopes.define(&n, t, own);
        }
    }

    /// A use of the local `e` needs type `ty`.
    fn refine(&mut self, e: &Expression<'_>, ty: &ValueType) {
        if let Expression::Identifier { name, .. } = e {
            self.scopes.refine(name, ty);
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
                } else if !given.default {
                    self.refine(target, &given.ty);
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
        let node = node_id(value);
        let want = declared
            .or(solved.clone())
            .or_else(|| self.scopes.refined(node).cloned());
        let Found { ty: found, default } = self.keep(value, want.as_ref());
        let ty = match (&want, solved) {
            // An index value stored in a local of another width (`let n: int = v.len()`).
            (_, Some(w)) if found.is_number() => w,
            (Some(w), _) => w.merge(&found).unwrap_or_else(|| w.clone()),
            (None, _) => found,
        };
        self.bind(pattern, &ty, true);
        if let Pattern::Identifier(n) | Pattern::MutBinding(n) = pattern {
            if want.is_none() && (default || ty.opaque().is_some()) {
                self.scopes.leave_open(n, node);
            }
        }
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

    /// `e` is a path in front of a call.
    fn name(&mut self, e: &Expression<'_>) {
        if let Some(t) = self.out.get_mut(&node_id(e)) {
            (t.ty, t.usage) = (ValueType::Name, None);
        }
    }

    /// The value of `e` is used at type `ty`, which is not its own.
    fn converted(&mut self, e: &Expression<'_>, ty: ValueType) {
        if let Some(t) = self.out.get_mut(&node_id(e)) {
            t.converted_to = Some(ty);
        }
    }

    fn infer(&mut self, e: &Expression<'_>, want: Option<&ValueType>, usage: Option<Use>) -> Found {
        let at = e.location().map(|l| (l.line, l.column));
        match e {
            Expression::Literal { value, .. } => {
                literal(value, at.and_then(|at| self.solved.literals.get(&at)), want)
            }
            Expression::Identifier { name, .. } => {
                if let Some(w) = want {
                    self.refine(e, w);
                }
                let local = self.scopes.read(name, at);
                Found {
                    ty: local.unwrap_or_else(|| self.names.value(name, want)),
                    default: self.scopes.is_default(name),
                }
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
            Expression::Call {
                function,
                arguments,
                ..
            } => self.call(function, arguments, want),
            Expression::MethodCall {
                object,
                method,
                type_args,
                arguments,
                ..
            } => {
                let written = MethodCall {
                    object,
                    method,
                    turbofish: type_args.as_deref().unwrap_or(&[]),
                    arguments,
                };
                self.method_call(&written, want)
            }
            Expression::FieldAccess { object, field, .. } => {
                self.field(object, field, want, usage).into()
            }
            Expression::StructLiteral { name, fields, .. } => {
                self.struct_literal(name, fields, want).into()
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
            Expression::Closure {
                parameters, body, ..
            } => self.closure(parameters, body, want).into(),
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
            Expression::MacroInvocation {
                name,
                args,
                is_repeat,
                ..
            } => self.built_in_macro(name, args, *is_repeat, want),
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
            Expression::Select { arms, .. } => self.select(arms, want),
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

    fn struct_literal(
        &mut self,
        name: &str,
        fields: &[(String, &Expression<'_>)],
        want: Option<&ValueType>,
    ) -> ValueType {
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
        let mut call = Call::new(declared.literal(made, given), Vec::new());
        if let Some(w) = want {
            call.expect(w);
        }
        for (i, (_, v)) in fields.iter().enumerate() {
            self.argument(&mut call, i, v, Some(Use::Moved));
        }
        call.result(None)
    }

    fn closure(
        &mut self,
        parameters: &[String],
        body: &Expression<'_>,
        want: Option<&ValueType>,
    ) -> ValueType {
        let (wants, result) = match want {
            Some(ValueType::Function { params, result }) => {
                (params.as_slice(), Some((**result).clone()))
            }
            _ => (&[][..], None),
        };
        self.scopes.enter();
        let mut params = Vec::new();
        for (i, p) in parameters.iter().enumerate() {
            let want = wants.get(i).cloned().unwrap_or(opaque(Why::Closure));
            let (ty, names) = closure_parameter(p, &want, &|t| self.names.read_type(t));
            for (n, t) in names {
                self.scopes.define(&n, t, false);
            }
            params.push(ty);
        }
        let outer = std::mem::replace(
            &mut self.result,
            result.clone().unwrap_or(opaque(Why::Closure)),
        );
        let value = self
            .keep(body, result.as_ref().filter(|r| r.opaque().is_none()))
            .ty;
        self.result = outer;
        self.scopes.leave();
        ValueType::Function {
            params,
            result: Box::new(value),
        }
    }

    fn select(&mut self, arms: &[SelectArm<'_>], want: Option<&ValueType>) -> Found {
        self.branches(arms.len(), want, &mut |t, i, want| {
            let arm = &arms[i];
            let source = arm.source.map(|s| t.look(s, None).ty);
            t.scopes.enter();
            let value = match (arm.kind, source) {
                (SelectKind::Recv | SelectKind::Wait, Some(ValueType::Core(_, ts)))
                    if ts.len() == 1 =>
                {
                    ts[0].clone()
                }
                _ => ValueType::Unit,
            };
            t.bind(&arm.pattern, &value, false);
            let v = t.keep(arm.body, want);
            t.scopes.leave();
            v
        })
    }

    // ---- calls

    /// Argument `i` of `call`: it takes the type its slot wants, and what it is fixes the slot's type parameters.
    fn argument(&mut self, call: &mut Call, i: usize, e: &Expression<'_>, usage: Option<Use>) {
        let want = call.wants(i);
        let found = self.expression(e, Some(&want), usage).ty;
        call.learn(i, &found);
    }

    /// Type the arguments of `call` and give its result. `uses` is what the callee does with each argument.
    fn apply(
        &mut self,
        call: &mut Call,
        arguments: &Arguments<'_, '_>,
        uses: &[Use],
        want: Option<&ValueType>,
    ) -> ValueType {
        // Closures last: their parameters are fixed by the other arguments (`fold(0, |a, x| a + x)`).
        let is_closure = |e: &Expression<'_>| matches!(e, Expression::Closure { .. });
        for closures in [false, true] {
            let typed = arguments.iter().map(|(_, e)| *e).enumerate();
            for (i, e) in typed.filter(|(_, e)| is_closure(e) == closures) {
                self.argument(call, i, e, uses.get(i).copied());
            }
        }
        call.result(want)
    }

    fn call_of(
        &mut self,
        signature: Signature,
        turbofish: &[Type],
        arguments: &Arguments<'_, '_>,
        uses: &[Use],
        want: Option<&ValueType>,
    ) -> Found {
        let given = self.type_arguments(turbofish);
        self.apply(&mut Call::new(signature, given), arguments, uses, want)
            .into()
    }

    fn type_arguments(&self, turbofish: &[Type]) -> Vec<ValueType> {
        turbofish.iter().map(|t| self.names.read_type(t)).collect()
    }

    fn untyped_arguments(&mut self, arguments: &Arguments<'_, '_>) {
        for (_, e) in arguments {
            self.expression(e, None, None);
        }
    }

    fn call(
        &mut self,
        function: &Expression<'_>,
        arguments: &Arguments<'_, '_>,
        want: Option<&ValueType>,
    ) -> Found {
        let path = match function {
            Expression::Identifier { name, .. } if !self.scopes.has(name) => Some(name.clone()),
            Expression::FieldAccess { object, field, .. } => {
                self.path(object).map(|p| format!("{p}::{field}"))
            }
            _ => None,
        };
        let Some(path) = path else {
            // A closure called where it is written (`5 |> |v| v + 1`) takes the types of its arguments.
            let want_function = matches!(function, Expression::Closure { .. }).then(|| {
                let params = arguments
                    .iter()
                    .map(|(_, a)| self.keep(a, None).ty)
                    .collect();
                ValueType::Function {
                    params,
                    result: Box::new(want.cloned().unwrap_or(opaque(Why::Closure))),
                }
            });
            // A local or a field that holds a function.
            return match self.look(function, want_function.as_ref()).ty {
                ValueType::Function { params, result } => {
                    let sig = Signature::of_value(params, *result);
                    self.call_of(sig, &[], arguments, &[], want)
                }
                other => {
                    self.untyped_arguments(arguments);
                    opaque(other.opaque().unwrap_or(Why::NoRule)).into()
                }
            };
        };
        if self.look(function, None).ty.opaque().is_some() {
            // The call says what is not known; its callee is a path.
            self.name(function);
        }
        self.named_call(&path, &[], arguments, want)
    }

    /// A call of what `path` names: a function, a variant, a built-in, or an associated function of a type.
    fn named_call(
        &mut self,
        path: &str,
        turbofish: &[Type],
        arguments: &Arguments<'_, '_>,
        want: Option<&ValueType>,
    ) -> Found {
        if let Some(wrapped) = self.wrapper(path, arguments, want) {
            return wrapped.into();
        }
        let path = self.names.called(path);
        let (d, core) = (self.names.declarations, self.names.core);
        if let Some(sig) = d.function(&path).cloned() {
            let leaf = path.rsplit("::").next().unwrap_or(&path);
            let uses = self.uses.get(&path).or_else(|| self.uses.get(leaf));
            let uses = uses.map_or(&[][..], Vec::as_slice);
            return self.call_of(sig.receiver_first(), turbofish, arguments, uses, want);
        }
        let moves = vec![Use::Moved; arguments.len()];
        if let Some(sig) = d.constructor(&path) {
            return self.call_of(sig, &[], arguments, &moves, want);
        }
        if let Some(i) = Intrinsic::from_call_name(&path) {
            let args: Vec<&Expression<'_>> = arguments.iter().map(|(_, e)| *e).collect();
            return self.built_in(i, &args, want);
        }
        // `Vec::new()`: the wanted type fixes the element.
        let of_core = path.rsplit_once("::").and_then(|(ty, name)| {
            core.associated(&self.names.read_type(&Type::Custom(ty.to_string())), name)
        });
        if let Some(sig) = of_core {
            return self.call_of(sig, turbofish, arguments, &moves, want);
        }
        self.untyped_arguments(arguments);
        opaque(self.names.unknown_call(&path)).into()
    }

    /// `Some(x)`, `Ok(x)`, `Err(e)`.
    fn wrapper(
        &mut self,
        path: &str,
        arguments: &Arguments<'_, '_>,
        want: Option<&ValueType>,
    ) -> Option<ValueType> {
        let (Some(w), [(_, value)]) = (Wrapper::named(path), arguments) else {
            return None;
        };
        let slot = want.and_then(|t| w.payload(t)).cloned();
        let found = self.keep(value, slot.as_ref()).ty;
        let held = Box::new(slot.and_then(|s| s.merge(&found)).unwrap_or(found));
        // The side this value does not hold.
        let other = |w: Wrapper| {
            Box::new(
                want.and_then(|t| w.payload(t))
                    .cloned()
                    .unwrap_or(opaque(Why::Unfixed)),
            )
        };
        Some(match w {
            Wrapper::Some => ValueType::Optional(held),
            Wrapper::Ok => ValueType::Outcome(held, other(Wrapper::Err)),
            Wrapper::Err => ValueType::Outcome(other(Wrapper::Ok), held),
        })
    }

    fn method_call(&mut self, written: &MethodCall<'_, '_>, want: Option<&ValueType>) -> Found {
        let MethodCall {
            object,
            method,
            turbofish,
            arguments,
        } = *written;
        if let Some(path) = self.path(object) {
            self.look(object, None);
            return self.named_call(&format!("{path}::{method}"), turbofish, arguments, want);
        }
        let core = self.names.core;
        let mut on = self.look(object, None);
        if core.changes(&on.ty, method) {
            self.place(object, Use::Changed);
        }
        // A number literal the other argument types: `2.max(n)`.
        if on.default {
            if let Some(w) = want.filter(|w| w.is_number()) {
                on = self.expression(object, Some(w), Some(Use::Shared));
            }
        }
        if let Some(ty) = self.signed_index_default(written, &on.ty) {
            return ty.into();
        }
        if let ValueType::User(name, _) = &on.ty {
            if let Some(t) = self.user_method(written, &on.ty, name, want) {
                return t;
            }
        }
        if let Some(sig) = core.method(&on.ty, method) {
            let mut call = Call::new(sig, self.type_arguments(turbofish));
            let uses = core.uses(&on.ty, method, arguments.len());
            let result = self.apply(&mut call, arguments, &uses, want);
            // `log.push(n)` says what an empty `log` holds.
            if on.ty.opaque() == Some(Why::Unfixed) {
                // The receiver as the signature declares it, so a parameter lands where it belongs.
                let mut parts = call.receiver_parts().into_iter();
                let known = on.ty.map_parts(&mut |t| {
                    parts
                        .next()
                        .and_then(|p| t.merge(&p))
                        .unwrap_or_else(|| t.clone())
                });
                self.refine(object, &known);
            }
            return Found {
                default: on.default && result == on.ty,
                ty: result,
            };
        }
        let of_program = matches!(on.ty, ValueType::User(..) | ValueType::Param(_));
        if method == OPT_CHAIN && !of_program {
            return self.optional_chain(&on.ty, arguments).into();
        }
        self.untyped_arguments(arguments);
        let found = core.any_method(&on.ty, method, want);
        match on.ty.opaque() {
            _ if of_program => found,
            Some(why) if found.opaque().is_some() => opaque(why),
            _ if found == opaque(Why::Trait) => opaque(Why::Undeclared),
            _ => found,
        }
        .into()
    }

    /// A method, or a field that holds a function, of the user type `name`.
    fn user_method(
        &mut self,
        written: &MethodCall<'_, '_>,
        on: &ValueType,
        name: &str,
        want: Option<&ValueType>,
    ) -> Option<Found> {
        let MethodCall {
            object,
            method,
            turbofish,
            arguments,
        } = *written;
        let key = format!("{name}::{method}");
        let d = self.names.declarations;
        if let Some(sig) = d.function(&key).filter(|s| s.receiver.is_some()) {
            let uses = self.uses.get(&key).map_or(&[][..], Vec::as_slice);
            if let Some(u @ (Use::Changed | Use::Moved)) = uses.first() {
                self.expression(object, None, Some(*u));
            }
            let mut call = Call::new(sig.clone(), self.type_arguments(turbofish));
            call.on(on);
            let result = self.apply(&mut call, arguments, uses.get(1..).unwrap_or(&[]), want);
            if let (Some(r), Some(Why::Unfixed)) = (call.receiver(), on.opaque()) {
                self.refine(object, &r);
            }
            return Some(result.into());
        }
        let held = d.fields(name)?.fields.iter().find(|(n, _)| n == method);
        match held {
            Some((_, ValueType::Function { params, result })) => {
                let sig = Signature::of_value(params.clone(), (**result).clone());
                Some(self.call_of(sig, &[], arguments, &[], want))
            }
            _ => None,
        }
    }

    /// `text.find("x") ?? -1`: an index with a signed default is an `int`, and the index is converted (OPT-DEFAULT).
    fn signed_index_default(
        &mut self,
        written: &MethodCall<'_, '_>,
        on: &ValueType,
    ) -> Option<ValueType> {
        let [(_, given)] = written.arguments else {
            return None;
        };
        if *on != ValueType::Optional(Box::new(ValueType::INDEX)) {
            return None;
        }
        let slot = self.names.core.default_slot(on, written.method)?;
        let default = match given {
            Expression::Closure { body, .. } if slot.made => *body,
            e if !slot.made => *e,
            _ => return None,
        };
        let signed = match default {
            Expression::Unary {
                op: UnaryOp::Neg, ..
            } => true,
            Expression::Literal { .. } => false,
            e => matches!(self.look(e, None).ty, ValueType::Int { signed: true, .. }),
        };
        if !signed {
            return None;
        }
        self.keep(given, Some(&slot.of(&ValueType::INT)));
        self.converted(
            written.object,
            ValueType::Optional(Box::new(ValueType::INT)),
        );
        Some(ValueType::INT)
    }

    /// `a?.b` (`a.__opt_chain(|v| v.b)`): the result inside an option, once.
    fn optional_chain(&mut self, on: &ValueType, arguments: &Arguments<'_, '_>) -> ValueType {
        let want = ValueType::Function {
            params: vec![on.element()],
            result: Box::new(opaque(Why::Closure)),
        };
        match arguments {
            [(_, f)] => match self.keep(f, Some(&want)).ty {
                ValueType::Function { result, .. } if matches!(*result, ValueType::Optional(_)) => {
                    *result
                }
                ValueType::Function { result, .. } => ValueType::Optional(result),
                _ => opaque(Why::NoRule),
            },
            _ => opaque(Why::NoRule),
        }
    }

    // ---- built-in functions

    fn built_in_macro(
        &mut self,
        name: &str,
        args: &[&Expression<'_>],
        is_repeat: bool,
        want: Option<&ValueType>,
    ) -> Found {
        match Intrinsic::from_macro_name(name) {
            Some(Intrinsic::Vec) if is_repeat => {
                let slot = want.map(ValueType::element);
                let Some((value, count)) = args.first().zip(args.get(1)) else {
                    return opaque(Why::NoRule).into();
                };
                let v = self.keep(value, slot.as_ref());
                self.look(count, Some(&ValueType::INDEX));
                Found {
                    ty: ValueType::List(Box::new(v.ty)),
                    default: v.default,
                }
            }
            Some(Intrinsic::Vec) => self.list(args, want),
            Some(i) => self.built_in(i, args, want),
            None => {
                args.iter()
                    .for_each(|a| drop(self.expression(a, None, None)));
                opaque(Why::NoRule).into()
            }
        }
    }

    fn built_in(
        &mut self,
        i: Intrinsic,
        args: &[&Expression<'_>],
        want: Option<&ValueType>,
    ) -> Found {
        if let (Intrinsic::AssertEq | Intrinsic::AssertNe, [a, b, rest @ ..]) = (i, args) {
            self.same(a, b, None);
            rest.iter().for_each(|a| drop(self.look(a, None)));
            return ValueType::Unit.into();
        }
        let mut first = None;
        for a in args {
            let found = self.look(a, want.filter(|_| i == Intrinsic::Debug));
            first.get_or_insert(found);
        }
        match i {
            Intrinsic::Format => ValueType::Text.into(),
            Intrinsic::Debug => first.unwrap_or(ValueType::Unit.into()),
            _ if i.diverges() => ValueType::Never.into(),
            _ => ValueType::Unit.into(),
        }
    }
}
