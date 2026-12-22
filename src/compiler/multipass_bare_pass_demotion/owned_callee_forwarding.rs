//! Parameters forwarded bare into a callee that owns the formal, and what a callee expects of an argument.

use super::hint_collection::{callee_name_from_expr, callee_registry_keys, is_vec_container_type};
use super::readonly_borrow_passthrough::{expr_mentions_param, statement_mentions_param};
use crate::analyzer::{OwnershipMode, SignatureRegistry};
use crate::parser::{Expression, Item, Program, Statement, Type};

// formals used only as `match` scrutinees (equality/discriminant compare)
/// must not demote to `&mut T`. Nested match on the same binding still counts.
pub fn param_used_only_as_match_scrutinee(body: &[&Statement], param_name: &str) -> bool {
    let mut saw_scrutinee = false;
    for stmt in body {
        match stmt_match_scrutinee_only(stmt, param_name, &mut saw_scrutinee) {
            ScrutineeScan::OtherUse => return false,
            ScrutineeScan::Ok => {}
        }
    }
    saw_scrutinee
}

enum ScrutineeScan {
    Ok,
    OtherUse,
}

fn stmt_match_scrutinee_only(stmt: &Statement, param_name: &str, saw: &mut bool) -> ScrutineeScan {
    match stmt {
        Statement::Match { value, arms, .. } => {
            if expr_is_bare_param(value, param_name) {
                *saw = true;
            } else if expr_mentions_param(value, param_name) {
                return ScrutineeScan::OtherUse;
            }
            for arm in arms {
                if let ScrutineeScan::OtherUse =
                    expr_match_scrutinee_only(arm.body, param_name, saw)
                {
                    return ScrutineeScan::OtherUse;
                }
                if let Some(g) = &arm.guard {
                    if expr_mentions_param(g, param_name) {
                        return ScrutineeScan::OtherUse;
                    }
                }
            }
            ScrutineeScan::Ok
        }
        Statement::If {
            condition,
            then_block,
            else_block,
            ..
        } => {
            if expr_mentions_param(condition, param_name) {
                return ScrutineeScan::OtherUse;
            }
            for s in then_block {
                if let ScrutineeScan::OtherUse = stmt_match_scrutinee_only(s, param_name, saw) {
                    return ScrutineeScan::OtherUse;
                }
            }
            if let Some(b) = else_block {
                for s in b {
                    if let ScrutineeScan::OtherUse = stmt_match_scrutinee_only(s, param_name, saw) {
                        return ScrutineeScan::OtherUse;
                    }
                }
            }
            ScrutineeScan::Ok
        }
        Statement::Expression { expr, .. }
        | Statement::Return {
            value: Some(expr), ..
        } => expr_match_scrutinee_only(expr, param_name, saw),
        Statement::Return { .. } => ScrutineeScan::Ok,
        Statement::Let {
            value, else_block, ..
        } => {
            if let ScrutineeScan::OtherUse = expr_match_scrutinee_only(value, param_name, saw) {
                return ScrutineeScan::OtherUse;
            }
            if let Some(b) = else_block {
                for s in b {
                    if let ScrutineeScan::OtherUse = stmt_match_scrutinee_only(s, param_name, saw) {
                        return ScrutineeScan::OtherUse;
                    }
                }
            }
            ScrutineeScan::Ok
        }
        _ => {
            if statement_mentions_param(stmt, param_name) {
                ScrutineeScan::OtherUse
            } else {
                ScrutineeScan::Ok
            }
        }
    }
}

fn expr_match_scrutinee_only(expr: &Expression, param_name: &str, saw: &mut bool) -> ScrutineeScan {
    match expr {
        Expression::Block { statements, .. } => {
            for s in statements {
                if let ScrutineeScan::OtherUse = stmt_match_scrutinee_only(s, param_name, saw) {
                    return ScrutineeScan::OtherUse;
                }
            }
            ScrutineeScan::Ok
        }
        _ => {
            if expr_mentions_param(expr, param_name) {
                ScrutineeScan::OtherUse
            } else {
                ScrutineeScan::Ok
            }
        }
    }
}

pub(super) fn expr_is_bare_param(expr: &Expression, param_name: &str) -> bool {
    matches!(expr, Expression::Identifier { name, .. } if name == param_name)
}

pub(super) fn expr_is_field_or_index_of_param(expr: &Expression, param_name: &str) -> bool {
    match expr {
        Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
            matches!(
                object,
                Expression::Identifier { name, .. } if name == param_name
            ) || expr_is_field_or_index_of_param(object, param_name)
        }
        _ => false,
    }
}

/// True when `param` is passed bare into a callee formal that is Owned in the registry
// (`return_f64(buf) { return_f64_ffi(buf) }` with FFI `buf: Vec`).
pub(super) fn param_forwarded_bare_into_owned_callee(
    body: &[&Statement],
    param_name: &str,
    registry: &SignatureRegistry,
    programs: &[&Program],
) -> bool {
    body.iter()
        .any(|stmt| stmt_forwards_bare_into_owned_callee(stmt, param_name, registry, programs))
}

fn stmt_forwards_bare_into_owned_callee(
    stmt: &Statement,
    param_name: &str,
    registry: &SignatureRegistry,
    programs: &[&Program],
) -> bool {
    match stmt {
        Statement::Expression { expr, .. }
        | Statement::Return {
            value: Some(expr), ..
        }
        | Statement::Assignment { value: expr, .. } => {
            expr_forwards_bare_into_owned_callee(expr, param_name, registry, programs)
        }
        Statement::Let {
            value, else_block, ..
        } => {
            expr_forwards_bare_into_owned_callee(value, param_name, registry, programs)
                || else_block.as_ref().is_some_and(|b| {
                    b.iter().any(|s| {
                        stmt_forwards_bare_into_owned_callee(s, param_name, registry, programs)
                    })
                })
        }
        Statement::If {
            then_block,
            else_block,
            condition,
            ..
        } => {
            expr_forwards_bare_into_owned_callee(condition, param_name, registry, programs)
                || then_block.iter().any(|s| {
                    stmt_forwards_bare_into_owned_callee(s, param_name, registry, programs)
                })
                || else_block.as_ref().is_some_and(|b| {
                    b.iter().any(|s| {
                        stmt_forwards_bare_into_owned_callee(s, param_name, registry, programs)
                    })
                })
        }
        Statement::While {
            body, condition, ..
        } => {
            expr_forwards_bare_into_owned_callee(condition, param_name, registry, programs)
                || body.iter().any(|s| {
                    stmt_forwards_bare_into_owned_callee(s, param_name, registry, programs)
                })
        }
        Statement::For { body, iterable, .. } => {
            expr_forwards_bare_into_owned_callee(iterable, param_name, registry, programs)
                || body.iter().any(|s| {
                    stmt_forwards_bare_into_owned_callee(s, param_name, registry, programs)
                })
        }
        Statement::Match { value, arms, .. } => {
            expr_forwards_bare_into_owned_callee(value, param_name, registry, programs)
                || arms.iter().any(|arm| {
                    expr_forwards_bare_into_owned_callee(arm.body, param_name, registry, programs)
                })
        }
        _ => false,
    }
}

fn expr_forwards_bare_into_owned_callee(
    expr: &Expression,
    param_name: &str,
    registry: &SignatureRegistry,
    programs: &[&Program],
) -> bool {
    match expr {
        Expression::Call {
            function,
            arguments,
            ..
        } => {
            if let Some(name) = callee_name_from_expr(function) {
                for (arg_i, (_, arg)) in arguments.iter().enumerate() {
                    if expr_is_bare_param(arg, param_name) {
                        // Registry Borrowed/shared-ref beats AST Custom-as-owned fallback
                        // (`out_degree` → demoted `vertex_index(&view)`; BT peers).
                        if callee_arg_expects_shared_ref(registry, &name, arg_i)
                            || callee_arg_registry_is_borrowed(registry, &name, arg_i)
                        {
                            continue;
                        }
                        if callee_arg_expects_owned(registry, &name, arg_i)
                            || callee_arg_expects_owned_in_programs(programs, &name, arg_i)
                        {
                            return true;
                        }
                    }
                }
            }
            expr_forwards_bare_into_owned_callee(function, param_name, registry, programs)
                || arguments.iter().any(|(_, arg)| {
                    expr_forwards_bare_into_owned_callee(arg, param_name, registry, programs)
                })
        }
        Expression::MethodCall {
            object,
            method,
            arguments,
            ..
        } => {
            for (arg_i, (_, arg)) in arguments.iter().enumerate() {
                if expr_is_bare_param(arg, param_name) {
                    if callee_arg_expects_shared_ref(registry, method, arg_i)
                        || callee_arg_registry_is_borrowed(registry, method, arg_i)
                    {
                        continue;
                    }
                    if callee_arg_expects_owned(registry, method, arg_i)
                        || callee_arg_expects_owned_in_programs(programs, method, arg_i)
                    {
                        return true;
                    }
                }
            }
            expr_forwards_bare_into_owned_callee(object, param_name, registry, programs)
                || arguments.iter().any(|(_, arg)| {
                    expr_forwards_bare_into_owned_callee(arg, param_name, registry, programs)
                })
        }
        Expression::Block { statements, .. } => statements
            .iter()
            .any(|s| stmt_forwards_bare_into_owned_callee(s, param_name, registry, programs)),
        Expression::Binary { left, right, .. } => {
            expr_forwards_bare_into_owned_callee(left, param_name, registry, programs)
                || expr_forwards_bare_into_owned_callee(right, param_name, registry, programs)
        }
        Expression::Unary { operand, .. }
        | Expression::FieldAccess {
            object: operand, ..
        }
        | Expression::Index {
            object: operand, ..
        }
        | Expression::TryOp { expr: operand, .. }
        | Expression::Await { expr: operand, .. } => {
            expr_forwards_bare_into_owned_callee(operand, param_name, registry, programs)
        }
        Expression::Array { elements, .. } | Expression::Tuple { elements, .. } => elements
            .iter()
            .any(|e| expr_forwards_bare_into_owned_callee(e, param_name, registry, programs)),
        Expression::StructLiteral { fields, .. } => fields
            .iter()
            .any(|(_, e)| expr_forwards_bare_into_owned_callee(e, param_name, registry, programs)),
        _ => false,
    }
}

fn callee_arg_expects_owned(
    registry: &SignatureRegistry,
    callee_name: &str,
    arg_index: usize,
) -> bool {
    for key in callee_registry_keys(callee_name, registry) {
        let Some(sig) = registry.get_signature(&key) else {
            continue;
        };
        let pidx = sig.arg_param_index(arg_index);
        if matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Owned)) {
            // Prefer explicit Owned; also treat missing demotion flags as owned when
            // the declared formal type is a bare (non-ref) Vec/Custom.
            let formal = sig
                .formal_param_types
                .get(pidx)
                .or_else(|| sig.param_types.get(pidx));
            if formal.is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)))
            {
                return true;
            }
            if sig.is_extern {
                return true;
            }
        }
    }
    false
}

/// Registry already converged this arg to Borrowed (even if types are still bare Custom).
// Beats AST `Custom` ⇒ Owned fallback so mutual read-only peers stay demoted.
pub(super) fn callee_arg_registry_is_borrowed(
    registry: &SignatureRegistry,
    callee_name: &str,
    arg_index: usize,
) -> bool {
    for key in callee_registry_keys(callee_name, registry) {
        let Some(sig) = registry.get_signature(&key) else {
            continue;
        };
        let pidx = sig.arg_param_index(arg_index);
        if matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Borrowed)) {
            return true;
        }
    }
    false
}

/// Registry already converged this arg to shared `&T` — do not treat bare forwards as
// owned consumption (CSR `vertex_index` after field-projection demotion).
pub(super) fn callee_arg_expects_shared_ref(
    registry: &SignatureRegistry,
    callee_name: &str,
    arg_index: usize,
) -> bool {
    for key in callee_registry_keys(callee_name, registry) {
        let Some(sig) = registry.get_signature(&key) else {
            continue;
        };
        let pidx = sig.arg_param_index(arg_index);
        if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx) {
            return true;
        }
        if matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Borrowed))
            && sig
                .param_types
                .get(pidx)
                .or_else(|| sig.formal_param_types.get(pidx))
                .is_some_and(|t| matches!(t, Type::Reference(_)))
        {
            return true;
        }
        if matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Borrowed))
            && sig
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(pidx))
                .copied()
                == Some(true)
        {
            return true;
        }
    }
    false
}

/// AST fallback when registry stubs are incomplete during bare-pass (extern FFI often
/// registered late). Owned bare formals on `extern fn` / free fns count as owned targets.
fn callee_arg_expects_owned_in_programs(
    programs: &[&Program],
    callee_name: &str,
    arg_index: usize,
) -> bool {
    let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
    for program in programs {
        for item in &program.items {
            let Item::Function { decl, .. } = item else {
                continue;
            };
            if decl.name != simple && decl.name != callee_name {
                continue;
            }
            let params: Vec<_> = decl
                .parameters
                .iter()
                .filter(|p| p.name != "self")
                .collect();
            let Some(param) = params.get(arg_index) else {
                continue;
            };
            if matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_)) {
                continue;
            }
            // Extern FFI and pub free wrappers declare owned Vec/Custom in source.
            if decl.is_extern
                || is_vec_container_type(&param.type_)
                || matches!(&param.type_, Type::Custom(_))
            {
                return true;
            }
        }
    }
    false
}
