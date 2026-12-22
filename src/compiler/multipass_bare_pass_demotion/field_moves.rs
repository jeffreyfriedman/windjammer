//! Field and index moves out of a parameter.

use super::hint_collection::is_copy_formal_name;
use crate::parser::{Expression, Item, Pattern, Program, Statement, Type};
use std::collections::HashSet;

/// P3.614: `for pair in headers { let key = pair.0 }` / `return pair.1` moves
/// non-Copy fields out of the loop element. Bare-pass must not demote that `Vec`
/// to `&Vec` (E0507 under borrowed for-in). Compare-only loops stay demotable
pub(super) fn param_for_in_moves_element_fields(body: &[&Statement], param_name: &str) -> bool {
    for stmt in body {
        match stmt {
            Statement::For {
                pattern,
                iterable,
                body: loop_body,
                ..
            } => {
                let iterates_param = matches!(
                    iterable,
                    Expression::Identifier { name, .. } if name == param_name
                );
                if iterates_param {
                    if let Pattern::Identifier(loop_var) = pattern {
                        if loop_body
                            .iter()
                            .any(|s| stmt_has_field_move_binding(s, loop_var))
                        {
                            return true;
                        }
                    } else if loop_body.iter().any(|s| {
                        // Tuple destructure still moves when body reassigns/returns
                        // owned pieces via further field access on nested bindings.
                        stmt_has_field_move_binding(s, param_name)
                    }) {
                        // Destructured for-in over the param with residual field
                        // moves from the collection itself — keep owned.
                        return true;
                    }
                }
                if param_for_in_moves_element_fields(loop_body.as_slice(), param_name) {
                    return true;
                }
            }
            Statement::If {
                then_block,
                else_block,
                ..
            } => {
                if param_for_in_moves_element_fields(then_block.as_slice(), param_name) {
                    return true;
                }
                if let Some(e) = else_block {
                    if param_for_in_moves_element_fields(e.as_slice(), param_name) {
                        return true;
                    }
                }
            }
            Statement::While { body, .. } | Statement::Loop { body, .. } => {
                if param_for_in_moves_element_fields(body.as_slice(), param_name) {
                    return true;
                }
            }
            Statement::Match { arms, .. } => {
                for arm in arms {
                    if let Expression::Block { statements, .. } = arm.body {
                        if param_for_in_moves_element_fields(statements, param_name) {
                            return true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    false
}

pub(super) fn param_has_field_or_index_move_binding(body: &[&Statement], param_name: &str) -> bool {
    body.iter()
        .any(|stmt| stmt_has_field_move_binding(stmt, param_name))
}

/// Field/index moves that must keep Owned: non-let projections, or Let bindings of
/// non-Copy / non-text fields. Text/Copy Lets alone do not block bare-pass demotion
// (BT `let name = tree.nodes[i].name`).
pub(super) fn param_has_consuming_field_or_index_move(
    body: &[&Statement],
    param_name: &str,
    formal_ty: Option<&Type>,
    programs: &[&Program],
    copy_types: &HashSet<String>,
) -> bool {
    if param_has_non_let_field_or_index_move(body, param_name) {
        return true;
    }
    if !param_has_field_or_index_move_binding(body, param_name) {
        return false;
    }
    let Some(formal_ty) = formal_ty else {
        // No type info — fail closed (keep Owned / skip demotion).
        return true;
    };
    !param_let_field_moves_are_only_copy_or_text(body, param_name, formal_ty, programs, copy_types)
}

fn param_let_field_moves_are_only_copy_or_text(
    body: &[&Statement],
    param_name: &str,
    formal_ty: &Type,
    programs: &[&Program],
    copy_types: &HashSet<String>,
) -> bool {
    let mut saw = false;
    for stmt in body {
        if !stmt_let_field_moves_are_only_copy_or_text(
            stmt, param_name, formal_ty, programs, copy_types, &mut saw,
        ) {
            return false;
        }
    }
    saw
}

fn stmt_let_field_moves_are_only_copy_or_text(
    stmt: &Statement,
    param_name: &str,
    formal_ty: &Type,
    programs: &[&Program],
    copy_types: &HashSet<String>,
    saw: &mut bool,
) -> bool {
    match stmt {
        Statement::Let {
            value, else_block, ..
        } => {
            if expr_is_field_move_from_param(param_name, value) {
                match resolve_projected_expr_type(formal_ty, value, programs) {
                    Some(ty)
                        if crate::codegen::rust::types::is_windjammer_text_type(&ty)
                            || type_is_copy_for_bare_pass(&ty, copy_types) =>
                    {
                        *saw = true;
                    }
                    _ => return false,
                }
            }
            else_block.as_ref().is_none_or(|b| {
                b.iter().all(|s| {
                    stmt_let_field_moves_are_only_copy_or_text(
                        s, param_name, formal_ty, programs, copy_types, saw,
                    )
                })
            })
        }
        Statement::If {
            then_block,
            else_block,
            ..
        } => {
            then_block.iter().all(|s| {
                stmt_let_field_moves_are_only_copy_or_text(
                    s, param_name, formal_ty, programs, copy_types, saw,
                )
            }) && else_block.as_ref().is_none_or(|b| {
                b.iter().all(|s| {
                    stmt_let_field_moves_are_only_copy_or_text(
                        s, param_name, formal_ty, programs, copy_types, saw,
                    )
                })
            })
        }
        Statement::While { body, .. }
        | Statement::For { body, .. }
        | Statement::Loop { body, .. } => body.iter().all(|s| {
            stmt_let_field_moves_are_only_copy_or_text(
                s, param_name, formal_ty, programs, copy_types, saw,
            )
        }),
        Statement::Match { arms, .. } => arms.iter().all(|arm| {
            // Match arm bodies that are field moves are non-let consumes.
            !expr_is_field_move_from_param(param_name, arm.body)
        }),
        _ => true,
    }
}

fn type_is_copy_for_bare_pass(ty: &Type, copy_types: &HashSet<String>) -> bool {
    match ty {
        Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => true,
        Type::Custom(name) => is_copy_formal_name(name, copy_types),
        Type::Reference(inner) | Type::MutableReference(inner) => {
            type_is_copy_for_bare_pass(inner, copy_types)
        }
        _ => false,
    }
}

fn resolve_projected_expr_type(
    root_ty: &Type,
    expr: &Expression,
    programs: &[&Program],
) -> Option<Type> {
    match expr {
        Expression::Identifier { name, .. } => {
            // Should not resolve bare param as a "field move type", but allow root.
            let _ = name;
            Some(strip_ref_type(root_ty).clone())
        }
        Expression::FieldAccess { object, field, .. } => {
            let obj_ty = resolve_projected_expr_type(root_ty, object, programs)?;
            resolve_struct_field_type(&obj_ty, field, programs)
        }
        Expression::Index { object, .. } => {
            let obj_ty = resolve_projected_expr_type(root_ty, object, programs)?;
            element_type_of_container(&obj_ty)
        }
        _ => None,
    }
}

fn strip_ref_type(ty: &Type) -> &Type {
    match ty {
        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
        other => other,
    }
}

fn element_type_of_container(ty: &Type) -> Option<Type> {
    match strip_ref_type(ty) {
        Type::Vec(inner) => Some((**inner).clone()),
        Type::Array(inner, _) => Some((**inner).clone()),
        Type::Parameterized(name, args) if name == "Vec" || name == "Array" => {
            args.first().cloned()
        }
        Type::Custom(name) if name.starts_with("Vec<") => {
            // Best-effort parse `Vec<Foo>` custom encoding.
            let inner = name
                .strip_prefix("Vec<")
                .and_then(|s| s.strip_suffix('>'))?;
            Some(Type::Custom(inner.trim().to_string()))
        }
        _ => None,
    }
}

fn resolve_struct_field_type(owner_ty: &Type, field: &str, programs: &[&Program]) -> Option<Type> {
    let owner = strip_ref_type(owner_ty);
    let type_name = match owner {
        Type::Custom(name) => name.rsplit("::").next().unwrap_or(name),
        _ => return None,
    };
    for program in programs {
        for item in &program.items {
            let Item::Struct { decl, .. } = item else {
                continue;
            };
            if decl.name != type_name {
                continue;
            }
            for f in &decl.fields {
                if f.name == field {
                    return Some(f.field_type.clone());
                }
            }
        }
    }
    None
}

/// Field/index moves in return/expression position (not `let` bindings).
pub(super) fn param_has_non_let_field_or_index_move(body: &[&Statement], param_name: &str) -> bool {
    body.iter()
        .any(|stmt| stmt_has_non_let_field_move(stmt, param_name))
}

fn stmt_has_non_let_field_move(stmt: &Statement, param_name: &str) -> bool {
    match stmt {
        Statement::Let { else_block, .. } => else_block
            .as_ref()
            .is_some_and(|b| b.iter().any(|s| stmt_has_non_let_field_move(s, param_name))),
        Statement::Return {
            value: Some(expr), ..
        }
        | Statement::Expression { expr, .. } => expr_is_field_move_from_param(param_name, expr),
        Statement::If {
            then_block,
            else_block,
            ..
        } => {
            then_block
                .iter()
                .any(|s| stmt_has_non_let_field_move(s, param_name))
                || else_block
                    .as_ref()
                    .is_some_and(|b| b.iter().any(|s| stmt_has_non_let_field_move(s, param_name)))
        }
        Statement::While { body, .. }
        | Statement::For { body, .. }
        | Statement::Loop { body, .. } => body
            .iter()
            .any(|s| stmt_has_non_let_field_move(s, param_name)),
        Statement::Match { arms, .. } => arms
            .iter()
            .any(|arm| expr_is_field_move_from_param(param_name, arm.body)),
        _ => false,
    }
}

fn stmt_has_field_move_binding(stmt: &Statement, param_name: &str) -> bool {
    match stmt {
        Statement::Let {
            value, else_block, ..
        } => {
            expr_is_field_move_from_param(param_name, value)
                || else_block
                    .as_ref()
                    .is_some_and(|b| b.iter().any(|s| stmt_has_field_move_binding(s, param_name)))
        }
        // P3.582: `fn consume(csr) { csr.neighbors }` / `return csr.offsets` — field move.
        Statement::Return {
            value: Some(expr), ..
        }
        | Statement::Expression { expr, .. } => expr_is_field_move_from_param(param_name, expr),
        Statement::If {
            then_block,
            else_block,
            ..
        } => {
            then_block
                .iter()
                .any(|s| stmt_has_field_move_binding(s, param_name))
                || else_block
                    .as_ref()
                    .is_some_and(|b| b.iter().any(|s| stmt_has_field_move_binding(s, param_name)))
        }
        Statement::While { body, .. }
        | Statement::For { body, .. }
        | Statement::Loop { body, .. } => body
            .iter()
            .any(|s| stmt_has_field_move_binding(s, param_name)),
        Statement::Match { arms, .. } => arms
            .iter()
            .any(|arm| expr_is_field_move_from_param(param_name, arm.body)),
        _ => false,
    }
}

fn expr_is_field_move_from_param(param_name: &str, expr: &Expression) -> bool {
    expr_has_field_move_from_param(param_name, expr, true)
}

/// `value_position`: field/index is used as a value (return, let, call arg) → move.
/// Place position (method/index receiver, binary operand) → auto-borrow, not a move.
fn expr_has_field_move_from_param(
    param_name: &str,
    expr: &Expression,
    value_position: bool,
) -> bool {
    match expr {
        Expression::FieldAccess { object, .. } => {
            if value_position {
                matches!(
                    object,
                    Expression::Identifier { name, .. } if name == param_name
                ) || expr_has_field_move_from_param(param_name, object, true)
            } else {
                false
            }
        }
        Expression::Index { object, index, .. } => {
            // `vals[i]` / `param.field[i]` borrow the container; index expr is a value.
            expr_has_field_move_from_param(param_name, object, false)
                || expr_has_field_move_from_param(param_name, index, true)
        }
        // P3.583: field move into call/struct args (`decode_records(self.bytes)`).
        Expression::Call { arguments, .. } => arguments
            .iter()
            .any(|(_, arg)| expr_has_field_move_from_param(param_name, arg, true)),
        Expression::MethodCall {
            object, arguments, ..
        } => {
            expr_has_field_move_from_param(param_name, object, false)
                || arguments
                    .iter()
                    .any(|(_, arg)| expr_has_field_move_from_param(param_name, arg, true))
        }
        Expression::StructLiteral { fields, .. } => fields
            .iter()
            .any(|(_, v)| expr_has_field_move_from_param(param_name, v, true)),
        Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements
            .iter()
            .any(|e| expr_has_field_move_from_param(param_name, e, true)),
        Expression::Binary { left, right, .. } => {
            expr_has_field_move_from_param(param_name, left, false)
                || expr_has_field_move_from_param(param_name, right, false)
        }
        Expression::Unary { operand, .. } => {
            expr_has_field_move_from_param(param_name, operand, false)
        }
        Expression::TryOp { expr: operand, .. }
        | Expression::Await { expr: operand, .. }
        | Expression::Cast { expr: operand, .. }
        | Expression::AsyncCall { expr: operand, .. }
        | Expression::SpawnCall { expr: operand, .. }
        | Expression::Scope { body: operand, .. } => {
            expr_has_field_move_from_param(param_name, operand, true)
        }
        Expression::Select { arms, .. } => arms.iter().any(|a| {
            a.source
                .is_some_and(|s| expr_has_field_move_from_param(param_name, s, false))
                || expr_has_field_move_from_param(param_name, a.body, true)
        }),
        _ => false,
    }
}
