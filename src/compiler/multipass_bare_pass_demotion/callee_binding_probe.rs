//! Whole-binding returns, text builders and callees probed by more than one bare pass.

use super::hard_owned_forwarding::{
    param_forwarded_bare_into_hard_owned_callee, param_is_readonly_custom_walk_body,
    param_readonly_field_projection_only,
};
use super::hint_collection::{callee_name_from_expr, is_copy_formal_name, is_vec_container_type};
use super::owned_formal_restore::{
    associated_pub_owned_custom_formal_should_restore,
    programs_declare_pub_free_fn_owned_custom_formal_at, registry_key_is_type_qualified_method,
    registry_key_simple_name_is,
};
use super::readonly_borrow_passthrough::param_readonly_custom_borrow_passthrough;
use super::{HardOwnedCache, ProgramLookup};
use crate::analyzer::{FunctionSignature, SignatureRegistry};
use crate::parser::{Expression, Item, Program, Statement, Type};

/// Callee returns the whole `param` binding (directly or in a tuple) — must stay owned
/// so `(Row, T)` chain helpers can move `Row` out of the return type.
pub fn param_whole_binding_returned(body: &[&Statement], param_name: &str) -> bool {
    let len = body.len();
    for (i, stmt) in body.iter().enumerate() {
        let is_last = i == len - 1;
        match stmt {
            Statement::Return {
                value: Some(expr), ..
            } => {
                if expr_returns_whole_binding(param_name, expr) {
                    return true;
                }
            }
            Statement::Expression { expr, .. } if is_last => {
                let is_void_call = if let Expression::Call { function, .. } = expr {
                    matches!(
                        &**function,
                        Expression::Identifier { name, .. }
                            if matches!(
                                name.as_str(),
                                "println" | "print" | "eprintln" | "eprint" | "assert" | "panic"
                            )
                    )
                } else {
                    false
                };
                if !is_void_call && expr_returns_whole_binding(param_name, expr) {
                    return true;
                }
            }
            Statement::If {
                then_block,
                else_block,
                ..
            } => {
                if param_whole_binding_returned(then_block, param_name) {
                    return true;
                }
                if let Some(b) = else_block {
                    if param_whole_binding_returned(b, param_name) {
                        return true;
                    }
                }
            }
            Statement::Match { arms, .. } => {
                for arm in arms {
                    if expr_returns_whole_binding(param_name, arm.body) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn expr_returns_whole_binding(param_name: &str, expr: &Expression) -> bool {
    match expr {
        Expression::Identifier { name, .. } if name == param_name => true,
        Expression::Tuple { elements, .. } => elements
            .iter()
            .any(|elem| expr_returns_whole_binding(param_name, elem)),
        Expression::Call {
            function,
            arguments,
            ..
        } => {
            if let Expression::Identifier { name: fn_name, .. } = &**function {
                if crate::type_classification::is_language_level_payload_call_name(fn_name) {
                    return arguments.iter().any(|(_, arg)| {
                        matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                    });
                }
            }
            false
        }
        _ => false,
    }
}

/// Owned `string`/`Vec` formals on builders that return a Custom type store payload — keep
/// owned even when callers pass bare bindings (HTTP `ServerResponse::json(body: string)`).
pub(super) fn callee_owned_text_builder_stores_payload(
    sig: &FunctionSignature,
    param_idx: usize,
) -> bool {
    let owned_text = sig
        .formal_param_types
        .get(param_idx)
        .or_else(|| sig.param_types.get(param_idx))
        .is_some_and(|t| {
            crate::codegen::rust::types::is_windjammer_text_type(t)
                && !matches!(t, Type::Reference(_) | Type::MutableReference(_))
        });
    owned_text
        && sig.return_type.as_ref().is_some_and(|t| {
            matches!(t, Type::Custom(_))
                || matches!(t, Type::Parameterized(name, _) if name != "Result" && name != "Option")
        })
}

/// Public module APIs keep owned `Vec` / selected non-Copy `Custom` formals even when
// cross-module callers pass bare bindings (product decode_startup / live_publishable).
pub(super) fn callee_pub_owned_formal_skip_bare_pass(
    sig: &FunctionSignature,
    programs: &[&Program],
    registry: &SignatureRegistry,
    callee_key: &str,
    param_idx: usize,
    lookup: Option<&ProgramLookup<'_>>,
    cache: &HardOwnedCache,
) -> bool {
    let formal_ty = sig
        .formal_param_types
        .get(param_idx)
        .or_else(|| sig.param_types.get(param_idx));
    let Some(formal_ty) = formal_ty else {
        return false;
    };
    if matches!(formal_ty, Type::Reference(_) | Type::MutableReference(_)) {
        return false;
    }
    let simple = callee_key.rsplit("::").next().unwrap_or(callee_key);
    // Type::method keys are not free functions. Pub associated functions (no `self`)
    // with owned non-Copy Custom formals still restore Owned (
    // `VoxelMaterialEditor::new(palette: MaterialPalette)`).
    if registry_key_is_type_qualified_method(callee_key) {
        return associated_pub_owned_custom_formal_should_restore(
            sig, programs, callee_key, param_idx, lookup, formal_ty,
        );
    }
    let is_pub_free_fn = if let Some(lookup) = lookup {
        lookup.is_pub_free_fn(callee_key)
    } else {
        programs.iter().any(|program| {
            program.items.iter().any(|item| {
                matches!(item, Item::Function { decl, .. }
                    if registry_key_simple_name_is(callee_key, &decl.name)
                        && decl.is_pub
                        && decl.parent_type.is_none())
            })
        })
    };
    if !is_pub_free_fn {
        return false;
    }
    // P3.264: pub owned `string` formals (concat2/overlay_row/append_overlay_row)
    // must not bare-pass-demote to Borrowed while codegen still emits `String` —
    // that mismatch produces `&local` into owned formals at call sites.
    if crate::codegen::rust::types::is_windjammer_text_type(formal_ty) {
        return true;
    }
    let body_info = if let Some(lookup) = lookup {
        lookup.function_body(callee_key, param_idx)
    } else {
        find_function_body_for_registry_key(programs, callee_key, param_idx)
    };
    if let Some((param_name, body)) = body_info {
        // bare forward into hard Owned (extern / Vec / consuming
        // Custom). Soft Owned AST peers that are themselves readonly walks must not
        // lock the formal — mutual BT ticks converge to Borrowed.
        if param_forwarded_bare_into_hard_owned_callee(body, param_name, registry, programs, cache)
        {
            return true;
        }
    }
    if is_vec_container_type(formal_ty) {
        // lock owned pub `Vec` only when callers bare-pass the same binding
        // into this callee and at least one other (product `buf_len` + `decode_startup`).
        // Readonly pub helpers (`vertex_lookup_len`) stay demotable for for-in reuse.
        return if let Some(lookup) = lookup {
            lookup.multi_bare_targets.contains(simple)
        } else {
            programs_have_multi_callee_bare_probe_for_target(programs, simple)
        };
    }
    if matches!(formal_ty, Type::Custom(name) if {
        !crate::codegen::rust::types::is_windjammer_text_type(formal_ty)
            && !is_copy_formal_name(name, &std::collections::HashSet::new())
    }) {
        let body_info = if let Some(lookup) = lookup {
            lookup.function_body(callee_key, param_idx)
        } else {
            find_function_body_for_registry_key(programs, callee_key, param_idx)
        };
        if let Some((param_name, body)) = body_info {
            if param_readonly_field_projection_only(body, param_name) {
                return false;
            }
            // field/index reads + bare forward only into demoted shared-ref
            // siblings (`out_degree` → `vertex_index(&view)`). Positive allowlist —
            // mutating method receivers / owned peers stay locked Owned.
            if param_readonly_custom_borrow_passthrough(body, param_name, registry, programs) {
                return false;
            }
            // pub BT `tick_node` ↔ `tick_decorator_*` — mutual recursion keeps
            // AST peers looking Owned, so the passthrough check above fails on
            // `param_forwarded_bare_into_owned_callee`. Allow demotion when this body
            // is a read-only walk and bare forwards do not target hard Owned formals
            // (extern / Vec / consuming-body Custom). Peer readonly walks may still
            // look Owned from AST stubs — those are not hard consumes.
            if param_is_readonly_custom_walk_body(body, param_name)
                && !param_forwarded_bare_into_hard_owned_callee(
                    body, param_name, registry, programs, cache,
                )
            {
                return false;
            }
        }
        // pub APIs declare owned Custom formals in source — keep owned
        // even when a single caller bare-passes (`job_store_load_jobs(store, …)`).
        // Prefer ProgramLookup (O(1)); never rescan all programs per slot.
        let owned_custom = if let Some(lookup) = lookup {
            lookup.declares_pub_owned_custom_formal_at(
                callee_key,
                param_idx,
                &std::collections::HashSet::new(),
            )
        } else {
            programs_declare_pub_free_fn_owned_custom_formal_at(
                programs,
                callee_key,
                param_idx,
                &std::collections::HashSet::new(),
            )
        };
        if owned_custom {
            return true;
        }
        return if let Some(lookup) = lookup {
            lookup.multi_bare_targets.contains(simple)
        } else {
            programs_have_multi_callee_bare_probe_for_target(programs, simple)
        };
    }
    false
}

// caller passes the same binding bare into this callee and at least one other
/// (`on_startup`: `buf_len(buf)` + `decode_startup(buf)`; `claim_live`: probe + consumer).
fn programs_have_multi_callee_bare_probe_for_target(
    programs: &[&Program],
    target_callee: &str,
) -> bool {
    ProgramLookup::build(programs)
        .multi_bare_targets
        .contains(target_callee)
}

pub(super) fn collect_bare_callees_for_binding(
    stmts: &[&Statement],
    binding: &str,
    callees: &mut std::collections::BTreeSet<String>,
) {
    for stmt in stmts {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => visit_expr_bare_callees_for_binding(expr, binding, callees),
            Statement::Let {
                value, else_block, ..
            } => {
                visit_expr_bare_callees_for_binding(value, binding, callees);
                if let Some(b) = else_block {
                    collect_bare_callees_for_binding(b, binding, callees);
                }
            }
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                visit_expr_bare_callees_for_binding(condition, binding, callees);
                collect_bare_callees_for_binding(then_block, binding, callees);
                if let Some(b) = else_block {
                    collect_bare_callees_for_binding(b, binding, callees);
                }
            }
            Statement::While {
                body, condition, ..
            } => {
                visit_expr_bare_callees_for_binding(condition, binding, callees);
                collect_bare_callees_for_binding(body, binding, callees);
            }
            Statement::For { body, iterable, .. } => {
                visit_expr_bare_callees_for_binding(iterable, binding, callees);
                collect_bare_callees_for_binding(body, binding, callees);
            }
            Statement::Assignment { value, .. } => {
                visit_expr_bare_callees_for_binding(value, binding, callees);
            }
            Statement::Match { value, arms, .. } => {
                visit_expr_bare_callees_for_binding(value, binding, callees);
                for arm in arms {
                    visit_expr_bare_callees_for_binding(arm.body, binding, callees);
                }
            }
            _ => {}
        }
    }
}

fn visit_expr_bare_callees_for_binding(
    expr: &Expression,
    binding: &str,
    callees: &mut std::collections::BTreeSet<String>,
) {
    match expr {
        Expression::Call {
            function,
            arguments,
            ..
        } => {
            if arguments.iter().any(
                |(_, arg)| matches!(arg, Expression::Identifier { name, .. } if name == binding),
            ) {
                if let Some(name) = callee_name_from_expr(function) {
                    callees.insert(name.rsplit("::").next().unwrap_or(&name).to_string());
                }
            }
            visit_expr_bare_callees_for_binding(function, binding, callees);
            for (_, arg) in arguments {
                visit_expr_bare_callees_for_binding(arg, binding, callees);
            }
        }
        Expression::MethodCall {
            object, arguments, ..
        } => {
            visit_expr_bare_callees_for_binding(object, binding, callees);
            for (_, arg) in arguments {
                visit_expr_bare_callees_for_binding(arg, binding, callees);
            }
        }
        Expression::Block { statements, .. } => {
            collect_bare_callees_for_binding(statements, binding, callees);
        }
        Expression::Binary { left, right, .. } => {
            visit_expr_bare_callees_for_binding(left, binding, callees);
            visit_expr_bare_callees_for_binding(right, binding, callees);
        }
        Expression::Unary { operand, .. }
        | Expression::FieldAccess {
            object: operand, ..
        }
        | Expression::Index {
            object: operand, ..
        }
        | Expression::TryOp { expr: operand, .. }
        | Expression::Await { expr: operand, .. }
        | Expression::Cast { expr: operand, .. } => {
            visit_expr_bare_callees_for_binding(operand, binding, callees);
        }
        Expression::Array { elements, .. } | Expression::Tuple { elements, .. } => {
            for elem in elements {
                visit_expr_bare_callees_for_binding(elem, binding, callees);
            }
        }
        _ => {}
    }
}

pub(super) fn find_function_body_for_registry_key<'a>(
    programs: &'a [&Program],
    registry_key: &str,
    param_idx: usize,
) -> Option<(&'a str, &'a [&'a Statement<'a>])> {
    let simple = registry_key.rsplit("::").next().unwrap_or(registry_key);
    let type_method = registry_key_is_type_qualified_method(registry_key);
    for program in programs {
        for item in &program.items {
            if !type_method {
                if let Item::Function { decl, .. } = item {
                    if registry_key_simple_name_is(registry_key, &decl.name) {
                        let param = non_self_param(&decl.parameters, param_idx)?;
                        return Some((param.name.as_str(), decl.body.as_slice()));
                    }
                }
            }
            if let Item::Impl { block, .. } = item {
                if type_method {
                    let parent_leaf = registry_key
                        .rsplit_once("::")
                        .map(|(p, _)| p.rsplit("::").next().unwrap_or(p))
                        .unwrap_or(registry_key);
                    if block.type_name != parent_leaf {
                        continue;
                    }
                }
                for method in &block.functions {
                    if method.name == simple {
                        let param = non_self_param(&method.parameters, param_idx)?;
                        return Some((param.name.as_str(), method.body.as_slice()));
                    }
                }
            }
        }
    }
    None
}

pub(super) fn non_self_param<'a>(
    parameters: &'a [crate::parser::Parameter<'a>],
    param_idx: usize,
) -> Option<&'a crate::parser::Parameter<'a>> {
    // `param_idx` is the full signature index (self at 0 when present).
    let has_self = parameters.iter().any(|p| p.name == "self");
    if has_self {
        if param_idx == 0 {
            return None;
        }
        parameters
            .iter()
            .filter(|p| p.name != "self")
            .nth(param_idx - 1)
    } else {
        parameters.get(param_idx)
    }
}
