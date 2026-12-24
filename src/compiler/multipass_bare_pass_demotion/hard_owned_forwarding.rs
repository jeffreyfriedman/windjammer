//! Parameters forwarded bare into a callee whose formal must stay owned.

use super::callee_binding_probe::{
    find_function_body_for_registry_key, param_whole_binding_returned,
};
use super::field_moves::{
    param_has_field_or_index_move_binding, param_has_non_let_field_or_index_move,
};
use super::hint_collection::{callee_name_from_expr, is_vec_container_type, Callee};
use super::owned_callee_forwarding::{
    callee_arg_expects_shared_ref, callee_arg_registry_is_borrowed, expr_is_bare_param,
};
use super::param_usage::{
    param_moved_into_let_binding, param_stored_in_struct_literal, stmt_param_usage, ParamUsage,
};
use super::readonly_borrow_passthrough::expr_mentions_param;
use super::HardOwnedCache;
use crate::analyzer::{OwnershipMode, SignatureRegistry};
use crate::parser::{Expression, Item, Program, Statement, Type};

/// Callee body only reads `param` via `param.field` / `param[i]` in call arguments (HTTP
/// adapter `to_response(reply) { base_response(reply.status, reply.body) }`).
pub fn param_forwards_fields_in_call_args_only(body: &[&Statement], param_name: &str) -> bool {
    let mut saw = false;
    for stmt in body {
        match stmt_param_usage(stmt, param_name) {
            ParamUsage::None => {}
            ParamUsage::FieldInCallArg => saw = true,
            ParamUsage::Other => return false,
        }
    }
    saw
}

/// Readonly compare helpers (`keys_equal`: `a.bytes == b.bytes`) — not field moves
/// (`let bytes = key.bytes` in `MemoryEngine::get`).
pub(super) fn param_readonly_field_projection_only(body: &[&Statement], param_name: &str) -> bool {
    param_forwards_fields_in_call_args_only(body, param_name)
        && !param_has_field_or_index_move_binding(body, param_name)
}

// pub Custom formal used only via field/index projection and/or bare
/// forwards into callees that already emit shared `&T` (CSR out_degree → vertex_index).
/// True when `param` is only read via field/index projection, text field lets, or
/// bare-forwarded — no store / whole-binding return / non-let field move.
pub(super) fn param_is_readonly_custom_walk_body(body: &[&Statement], param_name: &str) -> bool {
    !param_has_non_let_field_or_index_move(body, param_name)
        && !param_stored_in_struct_literal(body, param_name)
        && !param_moved_into_let_binding(body, param_name)
        && !param_whole_binding_returned(body, param_name)
        && body
            .iter()
            .any(|stmt| statement_mentions_param_name(stmt, param_name))
}

/// Bare forward into extern / Vec / consuming-body Custom — real Owned contracts.
// Peer free-fns that are themselves readonly walks are excluded.
pub(super) fn param_forwarded_bare_into_hard_owned_callee(
    body: &[&Statement],
    param_name: &str,
    registry: &SignatureRegistry,
    programs: &[&Program],
    cache: &HardOwnedCache,
) -> bool {
    body.iter().any(|stmt| {
        stmt_forwards_bare_into_hard_owned_callee(stmt, param_name, registry, programs, cache)
    })
}

fn stmt_forwards_bare_into_hard_owned_callee(
    stmt: &Statement,
    param_name: &str,
    registry: &SignatureRegistry,
    programs: &[&Program],
    cache: &HardOwnedCache,
) -> bool {
    match stmt {
        Statement::Expression { expr, .. }
        | Statement::Return {
            value: Some(expr), ..
        }
        | Statement::Assignment { value: expr, .. } => {
            expr_forwards_bare_into_hard_owned_callee(expr, param_name, registry, programs, cache)
        }
        Statement::Let {
            value, else_block, ..
        } => {
            expr_forwards_bare_into_hard_owned_callee(value, param_name, registry, programs, cache)
                || else_block.as_ref().is_some_and(|b| {
                    b.iter().any(|s| {
                        stmt_forwards_bare_into_hard_owned_callee(
                            s, param_name, registry, programs, cache,
                        )
                    })
                })
        }
        Statement::If {
            then_block,
            else_block,
            condition,
            ..
        } => {
            expr_forwards_bare_into_hard_owned_callee(
                condition, param_name, registry, programs, cache,
            ) || then_block.iter().any(|s| {
                stmt_forwards_bare_into_hard_owned_callee(s, param_name, registry, programs, cache)
            }) || else_block.as_ref().is_some_and(|b| {
                b.iter().any(|s| {
                    stmt_forwards_bare_into_hard_owned_callee(
                        s, param_name, registry, programs, cache,
                    )
                })
            })
        }
        Statement::While {
            body, condition, ..
        } => {
            expr_forwards_bare_into_hard_owned_callee(
                condition, param_name, registry, programs, cache,
            ) || body.iter().any(|s| {
                stmt_forwards_bare_into_hard_owned_callee(s, param_name, registry, programs, cache)
            })
        }
        Statement::For { body, iterable, .. } => {
            expr_forwards_bare_into_hard_owned_callee(
                iterable, param_name, registry, programs, cache,
            ) || body.iter().any(|s| {
                stmt_forwards_bare_into_hard_owned_callee(s, param_name, registry, programs, cache)
            })
        }
        Statement::Match { value, arms, .. } => {
            expr_forwards_bare_into_hard_owned_callee(value, param_name, registry, programs, cache)
                || arms.iter().any(|arm| {
                    expr_forwards_bare_into_hard_owned_callee(
                        arm.body, param_name, registry, programs, cache,
                    )
                })
        }
        _ => false,
    }
}

fn expr_forwards_bare_into_hard_owned_callee(
    expr: &Expression,
    param_name: &str,
    registry: &SignatureRegistry,
    programs: &[&Program],
    cache: &HardOwnedCache,
) -> bool {
    match expr {
        Expression::Call {
            function,
            arguments,
            ..
        } => {
            if let Some(name) = callee_name_from_expr(function) {
                for (arg_i, (_, arg)) in arguments.iter().enumerate() {
                    if expr_is_bare_param(arg, param_name)
                        && callee_arg_is_hard_owned(registry, programs, Callee::Function(&name), arg_i, cache)
                    {
                        return true;
                    }
                }
            }
            expr_forwards_bare_into_hard_owned_callee(
                function, param_name, registry, programs, cache,
            ) || arguments.iter().any(|(_, arg)| {
                expr_forwards_bare_into_hard_owned_callee(
                    arg, param_name, registry, programs, cache,
                )
            })
        }
        Expression::MethodCall {
            object,
            method,
            arguments,
            ..
        } => {
            for (arg_i, (_, arg)) in arguments.iter().enumerate() {
                if expr_is_bare_param(arg, param_name)
                    && callee_arg_is_hard_owned(registry, programs, Callee::Method(method), arg_i, cache)
                {
                    return true;
                }
            }
            expr_forwards_bare_into_hard_owned_callee(object, param_name, registry, programs, cache)
                || arguments.iter().any(|(_, arg)| {
                    expr_forwards_bare_into_hard_owned_callee(
                        arg, param_name, registry, programs, cache,
                    )
                })
        }
        Expression::Block { statements, .. } => statements.iter().any(|s| {
            stmt_forwards_bare_into_hard_owned_callee(s, param_name, registry, programs, cache)
        }),
        Expression::Binary { left, right, .. } => {
            expr_forwards_bare_into_hard_owned_callee(left, param_name, registry, programs, cache)
                || expr_forwards_bare_into_hard_owned_callee(
                    right, param_name, registry, programs, cache,
                )
        }
        Expression::Unary { operand, .. }
        | Expression::FieldAccess {
            object: operand, ..
        }
        | Expression::Index {
            object: operand, ..
        }
        | Expression::TryOp { expr: operand, .. }
        | Expression::Await { expr: operand, .. } => expr_forwards_bare_into_hard_owned_callee(
            operand, param_name, registry, programs, cache,
        ),
        Expression::Array { elements, .. } | Expression::Tuple { elements, .. } => {
            elements.iter().any(|e| {
                expr_forwards_bare_into_hard_owned_callee(e, param_name, registry, programs, cache)
            })
        }
        Expression::StructLiteral { fields, .. } => fields.iter().any(|(_, e)| {
            expr_forwards_bare_into_hard_owned_callee(e, param_name, registry, programs, cache)
        }),
        _ => false,
    }
}

fn callee_arg_is_hard_owned(
    registry: &SignatureRegistry,
    programs: &[&Program],
    callee: Callee<'_>,
    arg_index: usize,
    cache: &HardOwnedCache,
) -> bool {
    let cache_key = (match callee {
        Callee::Function(name) => name.to_string(),
        Callee::Method(name) => format!(".{name}"),
    }, arg_index);
    if let Some(hit) = cache.get(&cache_key) {
        return hit;
    }
    let result = callee_arg_is_hard_owned_uncached(registry, programs, callee, arg_index);
    cache.insert(cache_key, result);
    result
}

fn callee_arg_is_hard_owned_uncached(
    registry: &SignatureRegistry,
    programs: &[&Program],
    callee: Callee<'_>,
    arg_index: usize,
) -> bool {
    if callee_arg_expects_shared_ref(registry, callee, arg_index)
        || callee_arg_registry_is_borrowed(registry, callee, arg_index)
    {
        return false;
    }
    for (key, sig) in callee.signatures(registry) {
        let pidx = sig.arg_param_index(arg_index);
        if sig.is_extern {
            return true;
        }
        let formal = sig
            .formal_param_types
            .get(pidx)
            .or_else(|| sig.param_types.get(pidx));
        if formal.is_some_and(is_vec_container_type) {
            return true;
        }
        // Custom (or generic user type, `Handle<T>`) formal: hard Owned only when the callee body consumes the binding.
        if formal.is_some_and(|t| {
            matches!(t, Type::Custom(_) | Type::Parameterized(..))
                && !crate::codegen::rust::types::is_windjammer_text_type(t)
        }) {
            if let Some((pname, body)) = find_function_body_for_registry_key(programs, &key, pidx) {
                if !param_is_readonly_custom_walk_body(body, pname) {
                    return true;
                }
                // Readonly-walk peer — not a hard consume (mutual BT ticks).
                continue;
            }
            // No body: treat Custom AST Owned as hard only when registry says Owned.
            if matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Owned)) {
                return true;
            }
        }
    }
    // Registry may omit extern stubs during bare-pass — AST
    // fallback for extern / Vec only (not all Custom — that re-broke ).
    callee_arg_is_hard_owned_in_programs(programs, callee.name(), arg_index)
}

/// AST fallback: `extern fn` / owned `Vec` formals when registry stubs are missing.
fn callee_arg_is_hard_owned_in_programs(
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
            if decl.is_extern || is_vec_container_type(&param.type_) {
                return true;
            }
        }
    }
    false
}

fn statement_mentions_param_name(stmt: &Statement, param_name: &str) -> bool {
    match stmt {
        Statement::Let {
            value, else_block, ..
        } => {
            expr_mentions_param(value, param_name)
                || else_block.as_ref().is_some_and(|b| {
                    b.iter()
                        .any(|s| statement_mentions_param_name(s, param_name))
                })
        }
        Statement::Expression { expr, .. }
        | Statement::Return {
            value: Some(expr), ..
        }
        | Statement::Assignment { value: expr, .. } => expr_mentions_param(expr, param_name),
        Statement::If {
            condition,
            then_block,
            else_block,
            ..
        } => {
            expr_mentions_param(condition, param_name)
                || then_block
                    .iter()
                    .any(|s| statement_mentions_param_name(s, param_name))
                || else_block.as_ref().is_some_and(|b| {
                    b.iter()
                        .any(|s| statement_mentions_param_name(s, param_name))
                })
        }
        Statement::While {
            body, condition, ..
        } => {
            expr_mentions_param(condition, param_name)
                || body
                    .iter()
                    .any(|s| statement_mentions_param_name(s, param_name))
        }
        Statement::For { body, iterable, .. } => {
            expr_mentions_param(iterable, param_name)
                || body
                    .iter()
                    .any(|s| statement_mentions_param_name(s, param_name))
        }
        Statement::Loop { body, .. } => body
            .iter()
            .any(|s| statement_mentions_param_name(s, param_name)),
        Statement::Match { value, arms, .. } => {
            expr_mentions_param(value, param_name)
                || arms
                    .iter()
                    .any(|arm| expr_mentions_param(arm.body, param_name))
        }
        _ => false,
    }
}
