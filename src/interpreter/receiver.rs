//! Does a method give its receiver away? Then the compiled receiver is an owned `self` and the method writes its own
//! copy; every other method that writes `self` takes `&mut self`, and the caller sees the write.
//!
//! Given away: returned as itself, put into a value the method builds (`Some(self)`, `Holder { p: self }`, `(self, 1)`)
//! or stored in a collection (`out.push(self)`). Handing it to a function (`keep(self)`), reading it (`self.clone()`,
//! `match self`) and naming it (`let old = self`) leave it where it is. tests/interpreter_self_assign_test.rs holds the
//! shapes to what the compiled programs print.

use super::call::Resolved;
use super::engine::{FuncDef, Interpreter};
use crate::parser::{Expression, OwnershipHint, Statement};
use std::rc::Rc;

type E = &'static Expression<'static>;
type S = &'static Statement<'static>;

/// Builtin methods that keep their argument: the collection (or channel) owns it from then on.
pub(crate) fn keeps_its_argument(method: &str) -> bool {
    matches!(
        method,
        "push" | "push_back" | "push_front" | "insert" | "send" | "try_send"
    )
}

/// `f` is declared `&mut self`, by itself or by the trait it implements: the caller's value whatever the body does.
pub(crate) fn declared_mut(it: &Interpreter, f: &Rc<FuncDef>) -> bool {
    let mut_self = |ps: &[crate::parser::Parameter<'static>]| {
        ps.first()
            .is_some_and(|p| p.name == "self" && p.ownership == OwnershipHint::Mut)
    };
    let Some(ty) = f.self_ty.as_deref() else {
        return mut_self(f.params);
    };
    mut_self(f.params)
        || it.trait_methods.iter().any(|(tr, (_, ms))| {
            ms.iter()
                .any(|m| m.name == f.name && mut_self(&m.parameters))
                && it
                    .methods
                    .get(&(ty.to_string(), format!("{tr}::{}", f.name)))
                    .is_some_and(|g| Rc::ptr_eq(g, f))
        })
}

pub(crate) fn gives_self_away(it: &mut Interpreter, f: &Rc<FuncDef>) -> bool {
    let returned = f
        .body
        .last()
        .filter(|_| f.ret.is_some())
        .map(|s| branch_values(s))
        .unwrap_or_default();
    returned.into_iter().any(|e| hands_over(it, f.module, e))
        || f.body
            .iter()
            .any(|s| returns_it(it, f.module, s) || gives(it, f.module, s))
}

fn is_self(e: E) -> bool {
    matches!(e, Expression::Identifier { name, .. } if name == "self")
}

/// The values a trailing statement leaves: its own, or one per branch.
fn branch_values(s: S) -> Vec<E> {
    match s {
        Statement::Expression { expr, .. } => leaves(expr),
        Statement::If {
            then_block,
            else_block,
            ..
        } => [Some(then_block), else_block.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|b| b.last())
            .flat_map(|s| branch_values(s))
            .collect(),
        Statement::Match { arms, .. } => arms.iter().flat_map(|a| leaves(a.body)).collect(),
        _ => Vec::new(),
    }
}

fn leaves(e: E) -> Vec<E> {
    match e {
        Expression::Block { statements, .. } => statements
            .last()
            .map(|s| branch_values(s))
            .unwrap_or_default(),
        e => vec![e],
    }
}

/// `return` of `self` anywhere under `s`, the blocks of `match` arms included.
fn returns_it(it: &mut Interpreter, module: usize, s: S) -> bool {
    match s {
        Statement::Return { value: Some(v), .. } => leaves(v).into_iter().any(|e| hands_over(it, module, e)),
        Statement::Match { arms, .. } => {
            arms.iter().any(|a| matches!(a.body, Expression::Block { statements, .. } if statements.iter().any(|s| returns_it(it, module, s))))
        }
        Statement::Expression { expr: Expression::Block { statements, .. }, .. } => statements.iter().any(|s| returns_it(it, module, s)),
        Statement::If { then_block, else_block, .. } => then_block.iter().chain(else_block.iter().flatten()).any(|s| returns_it(it, module, s)),
        Statement::For { body, .. } | Statement::While { body, .. } | Statement::Loop { body, .. } => body.iter().any(|s| returns_it(it, module, s)),
        _ => false,
    }
}

fn hands_over(it: &mut Interpreter, module: usize, e: E) -> bool {
    is_self(e) || keeps(it, module, e)
}

/// A statement that stores `self` in a value or a collection. What the block of a `match` arm does is not looked at: the compiled method keeps
/// `&mut self` there and stores a copy.
fn gives(it: &mut Interpreter, module: usize, s: S) -> bool {
    match s {
        Statement::Let { value, .. } | Statement::Expression { expr: value, .. } => {
            keeps(it, module, value)
        }
        Statement::Assignment { target, value, .. } => {
            is_self(value) && !is_self(target) || keeps(it, module, value)
        }
        Statement::If {
            then_block,
            else_block,
            ..
        } => then_block
            .iter()
            .chain(else_block.iter().flatten())
            .any(|s| gives(it, module, s)),
        Statement::For { body, .. }
        | Statement::While { body, .. }
        | Statement::Loop { body, .. } => body.iter().any(|s| gives(it, module, s)),
        Statement::Match { arms, .. } => arms.iter().any(|a| keeps(it, module, a.body)),
        _ => false,
    }
}

/// `e` builds or fills a value that holds `self`.
fn keeps(it: &mut Interpreter, module: usize, e: E) -> bool {
    match e {
        Expression::StructLiteral { fields, .. } => {
            fields.iter().any(|(_, v)| hands_over(it, module, v))
        }
        Expression::Tuple { elements, .. } => elements.iter().any(|v| hands_over(it, module, v)),
        Expression::Array { elements, .. } => elements.iter().any(|v| keeps(it, module, v)),
        Expression::Call {
            function,
            arguments,
            ..
        } => {
            let builds = matches!(function, Expression::Identifier { name, .. } if {
                let segs: Vec<&str> = name.split("::").collect();
                matches!(name.as_str(), "Some" | "Ok" | "Err")
                    || matches!(it.resolve_in(module, &segs), Ok(Some(Resolved::Variant(..) | Resolved::TupleStruct(_))))
            });
            arguments
                .iter()
                .any(|(_, a)| builds && is_self(a) || keeps(it, module, a))
        }
        Expression::MethodCall {
            method, arguments, ..
        } => {
            let stores = keeps_its_argument(method) && !it.methods.keys().any(|(_, m)| m == method);
            arguments
                .iter()
                .any(|(_, a)| stores && is_self(a) || keeps(it, module, a))
        }
        Expression::TryOp { expr, .. } => keeps(it, module, expr),
        _ => false,
    }
}
