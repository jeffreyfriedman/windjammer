//! Enforce the call-site ownership contract and IR forwarding-borrow params.

use crate::codegen::rust::generator::CodeGenerator;
use crate::ir::coercion::compute_coercion;
use crate::ir::coercion::CoercionKind;
use crate::ir::signature_bridge::safety_type_from_signature_param;
use crate::parser::{Expression, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Uses `emitted_owned_arg_contract` to handle stale analyzer metadata.
    pub(crate) fn enforce_call_site_ownership_contract(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        sig: &crate::analyzer::FunctionSignature,
        param_idx: usize,
        callee_name: &str,
        arg_index: usize,
    ) {
        if self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
            && !self.preregistered_free_call_arg_emits_owned(callee_name, arg_index)
            // Preregistered demotion (`authorization: &str`) beats stale Owned on the
            // registry/AST stub so method callers emit `&authorization` (P3.532).
            && !matches!(arg_expr, Expression::Closure { .. })
            && !sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx))
                .is_some_and(
                    crate::codegen::rust::stdlib_method_traits::formal_is_rust_closure_trait,
                )
        {
            if let Expression::Identifier { name, .. } = arg_expr {
                if self.current_function_params.iter().any(|p| p.name == *name)
                    && !coerced.starts_with('&')
                    && !coerced.starts_with("&mut ")
                {
                    // Shared `&str` / `&T`: borrow the owned outer formal (Deref coerces
                    // `String` → `str`). Do not clone — last-use move into `&` is enough.
                    *coerced = format!("&{coerced}");
                    return;
                }
            }
            // Call/MethodCall temps must fall through to owned peel — never
            // prefix `&callee()` here and never return early (blocks force_owned strip).
            if !matches!(
                arg_expr,
                Expression::Call { .. } | Expression::MethodCall { .. } | Expression::Closure { .. }
            )
                && !coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && !crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
                // P3.402: char / other Copy literals must not get `&` for Pattern/`&str`.
                && !crate::codegen::rust::call_site_borrow::expression_is_copy_literal(arg_expr)
                && !crate::codegen::rust::expression_utilities::is_rust_char_literal_text(coerced)
            {
                *coerced = format!("&{coerced}");
                return;
            }
            if !matches!(
                arg_expr,
                Expression::Call { .. } | Expression::MethodCall { .. }
            ) {
                return;
            }
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            if (self.borrowed_iterator_vars.contains(name)
                || self
                    .local_var_types
                    .get(name)
                    .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_))))
                && crate::codegen::rust::types::return_type_is_vec_of_shared_refs(
                    self.current_function_return_type.as_ref(),
                )
            {
                crate::codegen::rust::expression_utilities::strip_trailing_clone(coerced);
                return;
            }
        }
        let runtime_std_borrow =
            crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                &self.signature_registry,
                callee_name,
                Some(sig),
                arg_index,
            );
        let emits_shared_ref =
            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, param_idx);
        let global_emits_shared_ref = {
            let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
            let skip_bare_homonym =
                crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                    callee_name,
                );
            self.global_signature_registry.as_ref().is_some_and(|g| {
                let keys: Vec<&str> = if skip_bare_homonym {
                    vec![callee_name]
                } else {
                    vec![callee_name, simple]
                };
                keys.into_iter().any(|key| {
                    g.lookup_method(key).is_some_and(|gs| {
                        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            gs,
                            gs.arg_param_index(arg_index),
                        )
                    })
                })
            })
        };
        let mut_arg_emitted = {
            let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
            self.function_emitted_mut_arg_indices
                .get(callee_name)
                .or_else(|| self.function_emitted_mut_arg_indices.get(simple))
                .is_some_and(|indices| indices.contains(&arg_index))
        };
        let expects_mut = mut_arg_emitted
            || matches!(
                sig.param_types.get(param_idx),
                Some(Type::MutableReference(_))
            )
            || matches!(
                sig.formal_param_type(param_idx),
                Some(Type::MutableReference(_))
            )
            || matches!(
                crate::codegen::rust::call_signature_resolution::effective_param_ownership(
                    sig, param_idx,
                ),
                crate::analyzer::OwnershipMode::MutBorrowed,
            );
        // Registry-aware Copy aggregates (Lsn, …) always emit owned formals — strip over-borrow
        // even when `emitted_owned_arg_contract` lacks pure-analysis Copy knowledge (regression-060).
        // Stale `Reference(Lsn)` in formal_param_types must not block this: formal generation
        // strips Copy-aggregate `&T` while analyzer metadata may still wrap the type.
        // Never treat true `&mut T` / MutBorrowed slots as owned Copy (apply_rotation /
        // fill_grid / update_health_regen).
        //
        // when *this* callee's emission record says owned (`emitted_owned_arg_contract`),
        // do not let a stale *global* shared-ref hit (`global_emits_shared_ref`) block stripping
        // `&state.clone()` into an owned `PgWireServeState` formal.
        let local_owned_emission =
            crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, param_idx);
        let copy_aggregate_owned = !expects_mut
            && sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx))
                .is_some_and(|t| {
                    if matches!(t, Type::MutableReference(_)) {
                        return false;
                    }
                    let bare = match t {
                        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                        other => other,
                    };
                    self.is_type_copy(bare)
                        && !crate::type_classification::is_copy_pass_by_value_formal(bare)
                })
            && !emits_shared_ref
            && (local_owned_emission || !global_emits_shared_ref);
        let local_move_owned_text = matches!(
            arg_expr,
            Expression::Identifier { name, .. }
                if self.local_should_move_into_owned_text_formal(name, sig, arg_index)
        );
        let force_owned = local_move_owned_text
            || (!expects_mut
            && !self.is_collection_key_lookup_at_site(
                sig,
                arg_index,
                callee_name
                    .rsplit_once("::")
                    .filter(|_| {
                        crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
                            callee_name,
                        )
                    })
                    .map(|(ty, _)| {
                        ty.rsplit("::")
                            .next()
                            .unwrap_or(ty)
                            .split('<')
                            .next()
                            .unwrap_or(ty)
                    })
                    .or_else(|| {
                        crate::codegen::rust::stdlib_method_traits::receiver_type_from_qualified_sig(
                            sig,
                        )
                    }),
            )
            && (local_owned_emission
                || copy_aggregate_owned
                || crate::codegen::rust::signature_promotion::bare_formal_is_vec_or_map(
                    sig, param_idx,
                )
                || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                    sig, param_idx,
                ))
            && !runtime_std_borrow
            // Never strip `&` for text formals the callee emits as `&str` / shared ref
            // (regression-049 `replay_to_lsn(&self.path)`).
            && !emits_shared_ref
            // Same-file demotion is recorded on preregistered formals before sibling
            // bodies run (`encode_line` → `todo: &Todo`). Do not force-owned peel.
            && !self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
            // owned Call/MethodCall temps (`empty_bakeoff_run()`) must move into
            // owned Custom formals even when a stale global shared-ref homonym exists —
            // `&empty_bakeoff_run()` is never a valid shared-ref binding.
            && (local_owned_emission
                || !global_emits_shared_ref
                || matches!(
                    arg_expr,
                    Expression::Call { .. } | Expression::MethodCall { .. }
                )));
        // Owned emission wins over stale analyzer/IR Ref expectations (regression-060
        // `is_at_or_before(&through)` → `other: Lsn`). Strip before shared-borrow path.
        // Do not strip `.clone()` — Copy aggregates still need multi-use clones (dogfood seed_write).
        // Also peel parenthesized unary refs from expression codegen: `(&through)`.
        if force_owned {
            let before = coerced.trim().to_string();
            let mut s = before.clone();
            loop {
                if crate::ir::coercion::parens_wrap_whole(&s) {
                    let inner = s[1..s.len() - 1].trim().to_string();
                    if inner.starts_with('&') || inner.starts_with("&mut ") {
                        s = inner;
                        continue;
                    }
                }
                if s.starts_with("&mut ") {
                    s = s["&mut ".len()..].trim().to_string();
                    continue;
                }
                if s.starts_with('&') {
                    s = s[1..].trim().to_string();
                    continue;
                }
                break;
            }
            let expected = safety_type_from_signature_param(sig, param_idx);
            let actual = self.infer_call_arg_actual_safety_type(arg_expr, before.as_str());
            if matches!(compute_coercion(&actual, &expected), CoercionKind::Clone)
                && !s.ends_with(".clone()")
                && !s.ends_with(".to_string()")
                && !s.ends_with(".to_owned()")
            {
                // Copy formals / Copy cast values auto-copy — never
                // `(x as i32).clone()` into owned i32 slots.
                let formal_is_copy = sig
                    .formal_param_type(param_idx)
                    .or_else(|| sig.param_types.get(param_idx))
                    .is_some_and(|t| self.is_type_copy(t));
                let arg_is_copy = self.expression_is_copy(arg_expr)
                    || self.infer_expression_type(arg_expr).is_some_and(|t| {
                        let pointee = match &t {
                            Type::Reference(inner) | Type::MutableReference(inner) => {
                                inner.as_ref()
                            }
                            other => other,
                        };
                        self.is_type_copy(pointee)
                    })
                    || Self::arg_str_is_copy_scalar_numeric_cast(&s);
                // unit-enum Copy formals/args must not clone into owned slots.
                let unit_enum_copy = match arg_expr {
                    Expression::Identifier { name, .. } => self
                        .current_function_params
                        .iter()
                        .find(|p| p.name == *name)
                        .is_some_and(
                            |p| matches!(&p.type_, Type::Custom(n) if self.enum_is_unit_copy(n)),
                        ),
                    _ => false,
                } || sig
                    .formal_param_type(param_idx)
                    .or_else(|| sig.param_types.get(param_idx))
                    .is_some_and(|t| matches!(t, Type::Custom(n) if self.enum_is_unit_copy(n)));
                if !formal_is_copy && !arg_is_copy && !unit_enum_copy {
                    s = crate::codegen::rust::expression_utilities::append_rust_clone(&s);
                }
            }
            *coerced = s;
            return;
        }
        if self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
            || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, param_idx)
        {
            if local_move_owned_text {
                if coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                    *coerced =
                        crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
                            .to_string();
                }
                return;
            }
            // Owned clones/`to_string` deref-coerce to `&str` only. Custom `&T`
            // formals need `&item.clone()` (encode_line).
            let expected_for_clone = safety_type_from_signature_param(sig, param_idx);
            if crate::ir::coercion::rust_owned_temp_deref_coerces_into_shared_ref(
                &expected_for_clone,
            ) && (coerced.ends_with(".clone()")
                || coerced.ends_with(".to_string()")
                || coerced.ends_with(".to_owned()"))
            {
                let mut s = coerced.trim().to_string();
                while s.starts_with('&') {
                    s = s[1..].trim().to_string();
                }
                *coerced = s;
                return;
            }
            // Symmetric borrows for readonly helpers (`keys_equal(&a, &b)`).
            if let Expression::Identifier { name, .. } = arg_expr {
                let caller_borrowed_formal = self.emitted_rust_ref_formals.contains(name)
                    || (self.inferred_borrowed_params.contains(name)
                        && self.current_function_params.iter().any(|p| p.name == *name));
                let callee_param_is_current_fn_formal =
                    self.current_function_params.iter().any(|p| p.name == *name);
                if (caller_borrowed_formal || callee_param_is_current_fn_formal)
                    && !coerced.starts_with('&')
                    && !coerced.starts_with("&mut ")
                {
                    if !coerced.ends_with(".clone()") {
                        *coerced = format!("{coerced}.clone()");
                    }
                    *coerced = format!("&{coerced}");
                    return;
                }
                if (caller_borrowed_formal || callee_param_is_current_fn_formal)
                    && !coerced.ends_with(".clone()")
                    && self.identifier_binding_already_rust_ref(name)
                {
                    *coerced = format!("{coerced}.clone()");
                    *coerced = format!("&{coerced}");
                    return;
                }
            }
            if matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if self.identifier_binding_already_rust_ref(name)
            ) {
                // `&mut T` coerces to `&T` — never stack shared `&` (`&&mut`, `&&T`).
                *coerced = crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
                    .to_string();
                return;
            }
            // Call temps into owned formals must not grow `&`.
            // MethodCall `.clone()` into Custom `&T` does not autoborrow.
            // Cast-to-Copy/`usize` is a value (`idx as usize`), not a place.
            let clone_temp_needs_explicit_ref = matches!(arg_expr, Expression::MethodCall { .. })
                && (coerced.ends_with(".clone()")
                    || coerced.ends_with(".to_string()")
                    || coerced.ends_with(".to_owned()"))
                && !crate::ir::coercion::rust_owned_temp_deref_coerces_into_shared_ref(
                    &expected_for_clone,
                );
            if !coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && !crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
                && (!matches!(
                    arg_expr,
                    Expression::Call { .. }
                        | Expression::MethodCall { .. }
                        | Expression::Closure { .. }
                        | Expression::Cast { .. }
                ) || clone_temp_needs_explicit_ref)
                && !coerced.contains(" as usize")
            {
                *coerced = format!("&{coerced}");
            }
            // Vec literals at `append_put(&vec![…], …)` sites still need explicit `&`.
            if !coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && matches!(arg_expr, Expression::Array { .. })
            {
                *coerced = format!("&{coerced}");
            }
            return;
        }
        let expected = safety_type_from_signature_param(sig, param_idx);
        let actual = self.infer_call_arg_actual_safety_type(arg_expr, coerced.as_str());
        crate::ir::coercion::enforce_ownership_contract_on_coerced_arg_with_force_owned(
            coerced,
            &actual,
            &expected,
            force_owned,
            false,
            runtime_std_borrow,
        );
    }


    pub(super) fn ir_forwarding_borrow_param_at_call_site(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        param_idx: usize,
        arg_index: usize,
        receiver_type_name: Option<&str>,
        method: &str,
    ) -> bool {
        if crate::ir::signature_bridge::forwarding_borrow_metadata_requests_call_site_borrow(
            sig, param_idx,
        ) {
            return true;
        }
        if let (Some(global), Some(rt)) =
            (self.global_signature_registry.as_ref(), receiver_type_name)
        {
            let qualified = format!("{rt}::{method}");
            if let Some(gs) = global
                .get_signature(&qualified)
                .or_else(|| global.lookup_method(&qualified))
            {
                let gpidx = gs.arg_param_index(arg_index);
                if crate::ir::signature_bridge::forwarding_borrow_metadata_requests_call_site_borrow(
                    gs, gpidx,
                ) {
                    return true;
                }
            }
        }
        false
    }
}
