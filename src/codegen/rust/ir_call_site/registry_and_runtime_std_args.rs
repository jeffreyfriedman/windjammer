//! Registry borrows and runtime std call arguments, and the final IR call-argument pass.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use super::safety_type_inference::ownership_from_rust_expr;
use crate::parser::{Expression, Literal, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Cross-crate metadata (`WalSegment::append_put`) — borrow `vec![…]` and helper returns.
    pub(super) fn maybe_borrow_vec_or_helper_from_global_metadata(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
        arg_index: usize,
        receiver_type_name: Option<&str>,
        registry: &SignatureRegistry,
    ) {
        if coerced.starts_with('&') || coerced.starts_with("&mut ") {
            return;
        }
        let lvalue_borrow_site =
            crate::codegen::rust::call_site_borrow::expression_is_vec_literal_producer(arg_expr)
                || matches!(
                    arg_expr,
                    Expression::Index { .. }
                        | Expression::FieldAccess { .. }
                        | Expression::Call { .. }
                );
        if !lvalue_borrow_site {
            return;
        }
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let mut lookup_keys = vec![callee_name.to_string()];
        if let Some(rt) = receiver_type_name {
            lookup_keys.push(format!("{rt}::{simple}"));
        }
        let suffix = format!("::{simple}");
        let registries: Vec<&SignatureRegistry> = self
            .global_signature_registry
            .as_ref()
            .map(|g| vec![g.as_ref(), registry])
            .unwrap_or_else(|| vec![registry]);
        for reg in registries {
            if let Some(gs) = reg.find_unique_signature_ending_with(&suffix) {
                lookup_keys.push(gs.name.clone());
            }
            for key in &lookup_keys {
                let Some(gs) = reg.get_signature(key).or_else(|| reg.lookup_method(key)) else {
                    continue;
                };
                let pidx = gs.arg_param_index(arg_index);
                // P3.674: do not OR raw `forwarding_borrow_params` here — that dual-oracle
                // forced `&vec![…]` into codegen-owned Vec formals (WAL append_put after
                // P3.456 keep-owned), then the owned peel rewrote them to `.clone()`.
                // `call_site_needs_shared_ref_at_emit` already honors forwarding_borrow when
                // emit is shared-ref and denies it for owned-Vec/String emit (P3.589/647b).
                if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(gs, pidx)
                    || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(gs, pidx)
                    || crate::codegen::rust::call_site_borrow::callee_arg_expects_shared_vec_ref(
                        gs, arg_index,
                    )
                {
                    crate::codegen::rust::expression_utilities::strip_trailing_clone(coerced);
                    self.peel_redundant_to_string_for_shared_ref(arg_expr, coerced);
                    if !coerced.starts_with('&') {
                        *coerced = format!("&{coerced}");
                    }
                    return;
                }
            }
        }
    }


    pub(crate) fn apply_registry_borrow_to_call_arg(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        receiver_type_name: Option<&str>,
        method: &str,
        arg_index: usize,
        user_arg_count: Option<usize>,
    ) {
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.identifier_binding_already_rust_ref(name)
                || self.inferred_borrowed_params.contains(name)
                || self.str_ref_optimized_params.contains(name)
            {
                return;
            }
        }
        let Some(_rt) = receiver_type_name else {
            return;
        };
        let arg_count = user_arg_count.unwrap_or(arg_index + 1);
        let mut receiver_types: Vec<&str> = Vec::new();
        if let Some(rt) = receiver_type_name {
            receiver_types.push(rt);
        }
        if let Some(sn) = self.current_struct_name.as_deref() {
            if !receiver_types.contains(&sn) {
                receiver_types.push(sn);
            }
        }
        for rt in &receiver_types {
            let qualified = format!("{rt}::{method}");
            let initial = self.resolve_method_function_signature(rt, method, arg_count);
            let Some(sig) =
                self.refresh_call_site_signature_for_arg(initial, &qualified, arg_index)
            else {
                continue;
            };
            let pidx = sig.arg_param_index(arg_index);
            if let Some(resolved) = self.resolve_method_function_signature(rt, method, arg_count) {
                let ridx = resolved.arg_param_index(arg_index);
                let forwarding_borrow = self.ir_forwarding_borrow_param_at_call_site(
                    &resolved,
                    ridx,
                    arg_index,
                    Some(*rt),
                    method,
                );
                if (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &resolved, ridx,
                ) || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                    &resolved, ridx,
                ) || resolved.formal_param_type(ridx).is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && crate::type_classification::is_copy_pass_by_value_formal(t)
                }) || matches!(
                    resolved.param_ownership.get(ridx),
                    Some(crate::analyzer::OwnershipMode::Owned)
                )) && !forwarding_borrow
                    && !resolved
                        .param_types
                        .get(ridx)
                        .is_some_and(|t| matches!(t, Type::MutableReference(_)))
                {
                    if coerced.starts_with('&') {
                        *coerced = crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                            coerced,
                        );
                    } else if let Expression::Identifier { name, .. } = arg_expr {
                        if (self.emitted_rust_ref_formals.contains(name)
                            || self.inferred_borrowed_params.contains(name))
                            && !coerced.ends_with(".clone()")
                        {
                            *coerced = format!("{coerced}.clone()");
                        }
                    }
                    return;
                }
            }
            if let Some(global) = self.global_signature_registry.as_ref() {
                let qualified = format!("{rt}::{method}");
                if let Some(gs) = global.get_signature(&qualified) {
                    let gpidx = gs.arg_param_index(arg_index);
                    let owned_copy_scalar = gs.formal_param_type(gpidx).is_some_and(|t| {
                        !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                            && crate::type_classification::is_copy_pass_by_value_formal(t)
                    });
                    if owned_copy_scalar {
                        if coerced.starts_with('&') {
                            *coerced = crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                                coerced,
                            );
                        }
                        return;
                    }
                    if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(gs, gpidx)
                        && !coerced.starts_with('&')
                    {
                        crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(
                            coerced,
                        );
                        return;
                    }
                }
            }
            // Emitted owned formals win over stale MutBorrowed/Borrowed metadata.
            // Never peel true `&mut T` / MutBorrowed slots (auto_mut `fill(&mut buf)`):
            // AST bare `Vec`/`Custom` formals are still MutBorrowed after analyzer inference.
            let effective_own =
                crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                    &sig, arg_index,
                );
            let slot_expects_mut = sig
                .param_types
                .get(pidx)
                .is_some_and(|t| matches!(t, Type::MutableReference(_)))
                || matches!(effective_own, crate::analyzer::OwnershipMode::MutBorrowed);
            let forwarding_borrow = self.ir_forwarding_borrow_param_at_call_site(
                &sig,
                pidx,
                arg_index,
                Some(*rt),
                method,
            );
            // P3.647b: do not let forwarding_borrow block peel into owned Vec/Custom formals.
            let emitted_owned =
                crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&sig, pidx)
                    || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                        &sig, pidx,
                    );
            if !slot_expects_mut
                && (!forwarding_borrow || emitted_owned)
                && (emitted_owned
                    || self
                        .struct_method_ast_formal_param_types
                        .get(*rt)
                        .and_then(|methods| methods.get(method))
                        .and_then(|formals| formals.get(arg_index))
                        .is_some_and(|t| {
                            if matches!(t, Type::Reference(_) | Type::MutableReference(_)) {
                                return false;
                            }
                            if crate::type_classification::is_copy_pass_by_value_formal(t) {
                                return true;
                            }
                            !self.is_type_copy(t)
                                && !crate::codegen::rust::types::is_windjammer_text_type(t)
                        }))
            {
                if coerced.starts_with('&') {
                    *coerced =
                        crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                            coerced,
                        );
                } else if let Expression::Identifier { name, .. } = arg_expr {
                    if (self.emitted_rust_ref_formals.contains(name)
                        || self.inferred_borrowed_params.contains(name))
                        && !coerced.ends_with(".clone()")
                    {
                        *coerced = format!("{coerced}.clone()");
                    }
                }
                return;
            }
            let wants_shared_ref =
                crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, pidx)
                    || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx);
            let param_is_shared_ref_type = sig
                .param_types
                .get(pidx)
                .is_some_and(|t| matches!(t, Type::Reference(_)));
            let effective_own =
                crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                    &sig, arg_index,
                );
            let wants_mut = !wants_shared_ref
                && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &sig, pidx,
                )
                && !crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                    &sig, pidx,
                )
                && (sig
                    .param_types
                    .get(pidx)
                    .is_some_and(|t| matches!(t, Type::MutableReference(_)))
                    || (matches!(effective_own, crate::analyzer::OwnershipMode::MutBorrowed)
                        && !param_is_shared_ref_type));
            if wants_mut {
                if self.in_if_condition {
                    if let Expression::Identifier { name, .. } = arg_expr {
                        if self.current_fn_forward_ref_if_params.contains(name)
                            && self.caller_keeps_owned_outer_formal(name)
                        {
                            if coerced.starts_with("&mut ") {
                                *coerced = format!(
                                    "&{}",
                                    crate::codegen::rust::expression_utilities::borrow_base_expr(
                                        coerced,
                                    ),
                                );
                            } else if !coerced.starts_with('&') {
                                crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(
                                    coerced,
                                );
                            }
                            return;
                        }
                    }
                }
                if coerced.starts_with("&mut ") {
                    return;
                }
                Self::own_string_literal_text(arg_expr, coerced);
                // Mut borrow needs an lvalue — never `&mut binding.clone()`.
                // Auto-clone may have fired for reuse before demotion to `&mut Vec`.
                crate::codegen::rust::expression_utilities::apply_mut_borrow_prefix(coerced);
                return;
            }
            if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx)
                && !coerced.starts_with('&')
            {
                crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(coerced);
                return;
            }
        }
        if coerced.starts_with('&') {
            return;
        }
        for rt in &receiver_types {
            if self.method_registry_arg_expects_shared_borrow(rt, method, arg_index, arg_count) {
                crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(coerced);
                return;
            }
        }
        // Cross-crate metadata (`WalSegment::append_put`) — borrow vec literals and
        // helper returns even when local receiver-type inference failed.
        if crate::codegen::rust::call_site_borrow::expression_is_vec_literal_producer(arg_expr)
            || matches!(arg_expr, Expression::Call { .. })
        {
            if let Some(resolved) =
                self.resolve_call_signature_with_global(method, receiver_type_name, arg_count)
            {
                let pidx = resolved.sig.arg_param_index(arg_index);
                if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &resolved.sig,
                    pidx,
                ) && !coerced.starts_with('&')
                {
                    crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(coerced);
                    return;
                }
            }
            if let Some(global) = self.global_signature_registry.as_ref() {
                let qualified = receiver_type_name
                    .map(|rt| format!("{rt}::{method}"))
                    .unwrap_or_else(|| method.to_string());
                if let Some(gs) = global
                    .get_signature(&qualified)
                    .or_else(|| global.get_signature(method))
                {
                    let pidx = gs.arg_param_index(arg_index);
                    if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(gs, pidx)
                        && !coerced.starts_with('&')
                    {
                        crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(
                            coerced,
                        );
                    }
                }
            }
        }
        // Type-qualified associated calls (`Metric::new`) without a matching
        // `{Type}::{method}` signature must fail closed — never borrow via bare
        // method-name homonyms (`path::new` → Borrowed) for cross-crate Copy args.
        if let Some(rt) = receiver_type_name {
            let qualified = format!("{rt}::{method}");
            if crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
                &qualified,
            ) {
                return;
            }
        }
        if let Some(resolved) =
            self.resolve_call_signature_with_global(method, receiver_type_name, arg_count)
        {
            let pidx = resolved.sig.arg_param_index(arg_index);
            if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                &resolved.sig,
                pidx,
            ) {
                return;
            }
            if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&resolved.sig, pidx)
            {
                crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(coerced);
            }
        }
    }


    /// Runtime std modules declare owned WJ params but Rust takes `&T` / `&str`.
    pub(crate) fn finish_runtime_std_call_arg(
        &self,
        callee_name: &str,
        arg_index: usize,
        arg_expr: &Expression<'ast>,
        mut coerced: String,
        signature: Option<&crate::analyzer::FunctionSignature>,
        receiver_type_name: Option<&str>,
    ) -> String {
        if coerced.contains("string_to_ffi(") {
            return coerced;
        }
        let is_closure_arg = matches!(arg_expr, Expression::Closure { .. })
            || matches!(
                arg_expr,
                Expression::Binary {
                    op: crate::parser::BinaryOp::Or,
                    left,
                    ..
                } if matches!(
                    &**left,
                    Expression::Identifier { name, .. } if name == "move"
                )
            );
        if is_closure_arg {
            let mut s = coerced;
            while s.starts_with("&mut ") {
                s = s["&mut ".len()..].trim().to_string();
            }
            while s.starts_with('&') {
                s = s[1..].trim().to_string();
            }
            return s;
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.into_string_formal_params.contains(name) {
                let mut s = coerced;
                while s.starts_with("&mut ") {
                    s = s["&mut ".len()..].trim().to_string();
                }
                while s.starts_with('&') {
                    s = s[1..].trim().to_string();
                }
                crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut s);
                if !s.ends_with(".into()")
                    && !s.ends_with(".to_string()")
                    && !s.ends_with(".to_owned()")
                {
                    s = format!("{s}.into()");
                }
                return s;
            }
        }
        if ownership_from_rust_expr(coerced.as_str()).is_some() {
            return coerced;
        }
        if let Some(sig) = signature {
            let idx = sig.arg_param_index(arg_index);
            if crate::codegen::rust::call_signature_resolution::plain_string_owned_consumer_at_call_site(
                sig, idx,
            ) {
                while coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                    coerced = coerced[1..].trim().to_string();
                }
            } else if coerced.starts_with('&') {
                return coerced;
            }
        } else if coerced.starts_with('&') {
            return coerced;
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            // Only skip when Rust already emits this binding as a reference formal.
            // `identifier_already_ref` is too broad for match-arm payloads and
            // stale inferred_borrowed_params (json::get(&v) needs & on owned `v`).
            if self.emitted_rust_ref_formals.contains(name)
                || self.str_ref_optimized_params.contains(name)
                || self.current_function_params.iter().any(|p| {
                    p.name == *name
                        && matches!(p.type_, Type::Reference(_) | Type::MutableReference(_))
                })
            {
                return coerced;
            }
        }
        let module = callee_name.split("::").next().unwrap_or("");
        let method = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let inferred_type = self.infer_expression_type(arg_expr);
        let effective_module =
            crate::codegen::rust::stdlib_method_traits::resolve_runtime_std_module(
                module,
                receiver_type_name,
            );

        if !coerced.starts_with('&')
            && (crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                &self.signature_registry,
                callee_name,
                signature,
                arg_index,
            )
                || crate::codegen::rust::stdlib_method_traits::runtime_std_call_arg_needs_auto_borrow(
                    effective_module,
                    method,
                    signature,
                    arg_index,
                    inferred_type.as_ref(),
                    arg_expr,
                    receiver_type_name,
                ))
        {
            coerced = crate::ir::target_encodings::rust_shared_borrow(&coerced);
        }

        let signature_for_borrow =
            if crate::codegen::rust::call_signature_resolution::is_external_module_qualified_call(
                callee_name,
            ) {
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(callee_name))
                    .or(signature)
            } else {
                signature
            };

        if !coerced.starts_with('&') {
            if let Some(sig) = signature_for_borrow {
                let idx = sig.arg_param_index(arg_index);
                let param_ty = sig
                    .formal_param_type(idx)
                    .or_else(|| sig.param_types.get(idx));
                let effective_ownership =
                    crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                        sig, arg_index,
                    );
                // Plain WJ `string` / codegen-owned formals pass by value — stale analyzer
                // `Reference(str)` and Borrowed must not prefix `&field` (join_path seed).
                let owned_plain_string =
                    crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        sig, idx,
                    ) || crate::ir::emission_contract::plain_string_formal_passes_owned_at_call_site(
                        sig, idx,
                    ) || crate::ir::signature_bridge::call_site_expects_owned_pass(sig, idx)
                    || crate::codegen::rust::call_signature_resolution::plain_string_owned_consumer_at_call_site(
                        sig, idx,
                    );
                let callee_borrows_text = !owned_plain_string
                    && (param_ty.is_some_and(|t| {
                        crate::codegen::rust::string_utilities::param_is_rust_string_ref(t)
                            || crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                    }) || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(
                        sig, idx,
                    ) || (matches!(
                        effective_ownership,
                        crate::analyzer::OwnershipMode::Borrowed
                            | crate::analyzer::OwnershipMode::MutBorrowed
                    ) && crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        sig, idx,
                    ) && (param_ty
                        .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
                        || inferred_type
                            .as_ref()
                            .is_some_and(crate::codegen::rust::types::is_windjammer_text_type))));
                if callee_borrows_text
                    && matches!(
                        arg_expr,
                        Expression::Identifier { .. } | Expression::FieldAccess { .. }
                    )
                    && !matches!(
                        arg_expr,
                        Expression::Identifier { name, .. }
                            if self.binding_emits_as_rust_shared_ref(name)
                    )
                {
                    coerced = crate::ir::target_encodings::rust_shared_borrow(&coerced);
                }
            } else if crate::codegen::rust::call_signature_resolution::is_external_module_qualified_call(
                callee_name,
            ) {
                if let Some(global) = self.global_signature_registry.as_ref() {
                    if let Some(global_sig) = global.get_signature(callee_name) {
                        let effective =
                            crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                                global_sig, arg_index,
                            );
                        if matches!(
                            effective,
                            crate::analyzer::OwnershipMode::Borrowed
                                | crate::analyzer::OwnershipMode::MutBorrowed
                        ) && matches!(
                            arg_expr,
                            Expression::Identifier { .. } | Expression::FieldAccess { .. }
                        ) && !matches!(
                            arg_expr,
                            Expression::Identifier { name, .. }
                                if self.binding_emits_as_rust_shared_ref(name)
                        ) {
                            coerced =
                                crate::ir::target_encodings::rust_shared_borrow(&coerced);
                        }
                    }
                }
            }
        }

        if matches!(
                arg_expr,
                Expression::Literal {
                    value: Literal::String(_),
                    ..
                }
            )
            && coerced.ends_with(".to_string()")
            && crate::codegen::rust::stdlib_method_traits::runtime_or_str_ref_formal_skips_literal_owned(
                signature,
                arg_index,
            )
        {
            coerced = coerced
                .trim_end_matches(".to_string()")
                .to_string();
        }

        coerced
    }


    /// Strip spurious re-borrows when the argument is already a borrowed parameter.
    pub(super) fn finalize_ir_call_arg(
        &self,
        arg_expr: &Expression<'ast>,
        arg_str: &str,
        coerced: &str,
    ) -> String {
        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) {
            if let Some(rest) = coerced.strip_prefix("&mut ") {
                return rest.to_string();
            }
            if let Some(rest) = coerced.strip_prefix('&') {
                return rest.to_string();
            }
            return coerced.to_string();
        }

        let Expression::Identifier { name, .. } = arg_expr else {
            if arg_str.ends_with(".clone()")
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                return coerced[1..].to_string();
            }
            return coerced.to_string();
        };
        if self.inferred_mut_borrowed_params.contains(name) && coerced.starts_with("&mut ") {
            return coerced["&mut ".len()..].to_string();
        }
        if (self.identifier_already_ref(name)
            || self.emitted_rust_ref_formals.contains(name)
            || self.borrowed_iterator_vars.contains(name))
            && !self.inferred_mut_borrowed_params.contains(name)
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
        {
            if self.copy_match_payload_binding(name) {
                return coerced[1..].to_string();
            }
            // `&String` / text match payloads must not take the Copy
            // `&binding` → `*binding` path (later shared-ref re-borrow yields `&*ident`).
            let text_ref_binding = self.local_var_types.get(name).is_some_and(|t| {
                let inner = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                crate::codegen::rust::string_utilities::type_is_owned_string(inner)
                    || matches!(inner, Type::Custom(n) if n == "str" || n == "&str")
            });
            // `&T` is Copy as a reference. Deref (`*binding`) is only for a Copy
            // pointee. `HashMap::get` → `&Vec` must stay a clone into an owned
            // formal, not `*updated`.
            let pointee_is_copy = |t: &Type| {
                let inner = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                self.is_type_copy(inner)
            };
            let is_copy = !text_ref_binding
                && (self
                    .local_var_types
                    .get(name)
                    .is_some_and(&pointee_is_copy)
                    || self
                        .infer_expression_type(arg_expr)
                        .is_some_and(|t| pointee_is_copy(&t))
                    || self.binding_is_copy_pass_by_value_scalar(name));
            if is_copy {
                // `&binding.clone()` → `*binding` (never `*binding.clone()`, E0614 on Copy).
                let mut core = coerced[1..].to_string();
                crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut core);
                if core.starts_with('*') {
                    return core;
                }
                return format!("*{core}");
            }
            return coerced[1..].to_string();
        }
        coerced.to_string()
    }
}
