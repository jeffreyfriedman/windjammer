//! Parameters stored in a struct literal, moved into a `let` or used by value.

use super::owned_callee_forwarding::expr_is_bare_param;
use super::readonly_borrow_passthrough::{expr_mentions_param, statement_mentions_param};
use crate::parser::{Expression, Statement};

pub(super) fn param_stored_in_struct_literal(body: &[&Statement], param_name: &str) -> bool {
    body.iter()
        .any(|stmt| statement_stores_param_in_struct_literal(stmt, param_name))
}

// callee moves the formal into a local (`let mut out = store`) then mutates /
/// returns that local. The formal must stay owned — `&mut Store` cannot move into `out`.
pub(super) fn param_moved_into_let_binding(body: &[&Statement], param_name: &str) -> bool {
    body.iter()
        .any(|stmt| statement_moves_param_into_let(stmt, param_name))
}

fn statement_moves_param_into_let(stmt: &Statement, param_name: &str) -> bool {
    match stmt {
        Statement::Let {
            value, else_block, ..
        } => {
            expr_is_bare_param(value, param_name)
                || else_block.as_ref().is_some_and(|b| {
                    b.iter()
                        .any(|s| statement_moves_param_into_let(s, param_name))
                })
        }
        Statement::If {
            then_block,
            else_block,
            ..
        } => {
            then_block
                .iter()
                .any(|s| statement_moves_param_into_let(s, param_name))
                || else_block.as_ref().is_some_and(|b| {
                    b.iter()
                        .any(|s| statement_moves_param_into_let(s, param_name))
                })
        }
        Statement::While { body, .. }
        | Statement::For { body, .. }
        | Statement::Loop { body, .. } => body
            .iter()
            .any(|s| statement_moves_param_into_let(s, param_name)),
        Statement::Match { arms, .. } => arms.iter().any(|arm| {
            if let Expression::Block { statements, .. } = &arm.body {
                statements
                    .iter()
                    .any(|s| statement_moves_param_into_let(s, param_name))
            } else {
                false
            }
        }),
        Statement::Expression { expr, .. }
        | Statement::Return {
            value: Some(expr), ..
        }
        | Statement::Assignment { value: expr, .. } => {
            if let Expression::Block { statements, .. } = expr {
                statements
                    .iter()
                    .any(|s| statement_moves_param_into_let(s, param_name))
            } else {
                false
            }
        }
        _ => false,
    }
}

pub(super) enum ParamUsage {
    None,
    FieldInCallArg,
    Other,
}

pub(super) fn stmt_param_usage(stmt: &Statement, param_name: &str) -> ParamUsage {
    match stmt {
        Statement::Expression { expr, .. }
        | Statement::Return {
            value: Some(expr), ..
        } => expr_param_usage(expr, param_name),
        Statement::Return { .. } => ParamUsage::None,
        Statement::Let {
            value, else_block, ..
        } => {
            let mut usage = expr_param_usage(value, param_name);
            if let Some(b) = else_block {
                for s in b {
                    usage = usage.merge(stmt_param_usage(s, param_name));
                }
            }
            usage
        }
        Statement::If {
            then_block,
            else_block,
            ..
        } => {
            let mut usage = ParamUsage::None;
            for s in then_block {
                usage = usage.merge(stmt_param_usage(s, param_name));
            }
            if let Some(b) = else_block {
                for s in b {
                    usage = usage.merge(stmt_param_usage(s, param_name));
                }
            }
            usage
        }
        Statement::While { body, .. } | Statement::For { body, .. } => {
            let mut usage = ParamUsage::None;
            for s in body {
                usage = usage.merge(stmt_param_usage(s, param_name));
            }
            usage
        }
        Statement::Match { value, arms, .. } => {
            // `match bind_ast(ast) { … }` — the bare/field forward is in the
            // scrutinee call; arm bodies often never mention `ast` again.
            let mut usage = expr_param_usage(value, param_name);
            for arm in arms {
                usage = usage.merge(expr_param_usage(arm.body, param_name));
            }
            usage
        }
        _ => {
            if statement_mentions_param(stmt, param_name) {
                ParamUsage::Other
            } else {
                ParamUsage::None
            }
        }
    }
}

impl ParamUsage {
    pub(super) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (ParamUsage::Other, _) | (_, ParamUsage::Other) => ParamUsage::Other,
            (ParamUsage::FieldInCallArg, ParamUsage::FieldInCallArg) => ParamUsage::FieldInCallArg,
            (ParamUsage::FieldInCallArg, ParamUsage::None)
            | (ParamUsage::None, ParamUsage::FieldInCallArg) => ParamUsage::FieldInCallArg,
            (ParamUsage::None, ParamUsage::None) => ParamUsage::None,
        }
    }
}

fn expr_param_usage(expr: &Expression, param_name: &str) -> ParamUsage {
    match expr {
        Expression::Identifier { name, .. } if name == param_name => ParamUsage::Other,
        Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
            if matches!(
                object,
                Expression::Identifier { name, .. } if name == param_name
            ) {
                ParamUsage::FieldInCallArg
            } else {
                expr_param_usage(object, param_name)
            }
        }
        Expression::Call { arguments, .. } => {
            let mut usage = ParamUsage::None;
            for (_, arg) in arguments {
                usage = usage.merge(call_arg_param_usage(arg, param_name));
            }
            usage
        }
        Expression::MethodCall {
            object, arguments, ..
        } => {
            let mut usage = expr_param_usage(object, param_name);
            for (_, arg) in arguments {
                usage = usage.merge(call_arg_param_usage(arg, param_name));
            }
            usage
        }
        Expression::StructLiteral { fields, .. } => {
            if fields
                .iter()
                .any(|(_, v)| expr_mentions_param(v, param_name))
            {
                ParamUsage::Other
            } else {
                ParamUsage::None
            }
        }
        Expression::Binary { left, right, .. } => {
            expr_param_usage(left, param_name).merge(expr_param_usage(right, param_name))
        }
        Expression::Unary { operand, .. } => expr_param_usage(operand, param_name),
        Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
            let mut usage = ParamUsage::None;
            for elem in elements {
                usage = usage.merge(expr_param_usage(elem, param_name));
            }
            usage
        }
        Expression::Block { statements, .. } => {
            let mut usage = ParamUsage::None;
            for s in statements {
                usage = usage.merge(stmt_param_usage(s, param_name));
            }
            usage
        }
        _ => {
            if expr_mentions_param(expr, param_name) {
                ParamUsage::Other
            } else {
                ParamUsage::None
            }
        }
    }
}

fn call_arg_param_usage(expr: &Expression, param_name: &str) -> ParamUsage {
    match expr {
        Expression::FieldAccess { object, .. } | Expression::Index { object, .. }
            if matches!(
                object,
                Expression::Identifier { name, .. } if name == param_name
            ) =>
        {
            ParamUsage::FieldInCallArg
        }
        // Bare `f(param)` is a whole-binding forward — not a field projection
        // (`f(param.field)`). Misclassifying bare as FieldInCallArg made every
        // BT tick helper look field-forward-only and re-Owned Borrowed formals.
        Expression::Identifier { name, .. } if name == param_name => ParamUsage::Other,
        _ => expr_param_usage(expr, param_name),
    }
}

fn statement_stores_param_in_struct_literal(stmt: &Statement, param_name: &str) -> bool {
    match stmt {
        Statement::Expression { expr, .. }
        | Statement::Return {
            value: Some(expr), ..
        }
        | Statement::Assignment { value: expr, .. } => {
            expr_stores_param_in_struct_literal(expr, param_name)
        }
        Statement::Let {
            value, else_block, ..
        } => {
            expr_stores_param_in_struct_literal(value, param_name)
                || else_block.as_ref().is_some_and(|b| {
                    b.iter()
                        .any(|s| statement_stores_param_in_struct_literal(s, param_name))
                })
        }
        Statement::If {
            then_block,
            else_block,
            ..
        } => {
            then_block
                .iter()
                .any(|s| statement_stores_param_in_struct_literal(s, param_name))
                || else_block.as_ref().is_some_and(|b| {
                    b.iter()
                        .any(|s| statement_stores_param_in_struct_literal(s, param_name))
                })
        }
        // `while { out.versions[i] = Version { value: value } }` / push in loop
        // body must keep owned Value formals (not `&mut Value` at call sites).
        Statement::While { body, .. }
        | Statement::For { body, .. }
        | Statement::Loop { body, .. } => body
            .iter()
            .any(|s| statement_stores_param_in_struct_literal(s, param_name)),
        Statement::Match { value, arms, .. } => {
            expr_stores_param_in_struct_literal(value, param_name)
                || arms
                    .iter()
                    .any(|arm| expr_stores_param_in_struct_literal(arm.body, param_name))
        }
        _ => false,
    }
}

fn expr_stores_param_in_struct_literal(expr: &Expression, param_name: &str) -> bool {
    match expr {
        Expression::StructLiteral { fields, .. } => fields
            .iter()
            .any(|(_, v)| expr_mentions_param(v, param_name)),
        // Recurse for nested `Foo { x: param }` inside call args — do NOT treat bare
        // `callee(param)` as a struct-literal store (BT ticks).
        Expression::Call { arguments, .. } => arguments
            .iter()
            .any(|(_, arg)| expr_stores_param_in_struct_literal(arg, param_name)),
        Expression::MethodCall {
            object, arguments, ..
        } => {
            expr_stores_param_in_struct_literal(object, param_name)
                || arguments
                    .iter()
                    .any(|(_, arg)| expr_stores_param_in_struct_literal(arg, param_name))
        }
        Expression::Block { statements, .. } => statements
            .iter()
            .any(|s| statement_stores_param_in_struct_literal(s, param_name)),
        Expression::Binary { left, right, .. } => {
            expr_stores_param_in_struct_literal(left, param_name)
                || expr_stores_param_in_struct_literal(right, param_name)
        }
        Expression::Unary { operand, .. }
        | Expression::Cast { expr: operand, .. }
        | Expression::TryOp { expr: operand, .. }
        | Expression::Await { expr: operand, .. } => {
            expr_stores_param_in_struct_literal(operand, param_name)
        }
        Expression::Index { object, index, .. } => {
            expr_stores_param_in_struct_literal(object, param_name)
                || expr_stores_param_in_struct_literal(index, param_name)
        }
        _ => false,
    }
}
