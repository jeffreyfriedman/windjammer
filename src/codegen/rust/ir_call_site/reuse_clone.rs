//! Owned-move clones for arguments that are read again, and explicit refs passed to owned callee formals.

use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::{Expression, Type};

impl<'ast> CodeGenerator<'ast> {
    /// When a binding/path is moved and reused, and the final argument is passed by
    /// value (no leading `&`), ensure `.clone()` is present (regression-059).
    pub(super) fn ensure_owned_move_clone_for_reuse(
        &self,
        arg_expr: &Expression<'ast>,
        arg_str: &str,
        sig: &crate::analyzer::FunctionSignature,
        param_idx: usize,
        callee_name: &str,
        arg_index: usize,
    ) -> String {
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.caller_emits_mut_ref_formal(name)
                && self.callee_slot_emits_mut_borrow(callee_name, arg_index)
            {
                return arg_str.to_string();
            }
        }
        // Mut-ref call sites reborrow — never append `.clone()` onto `&mut place`
        // (auto_mut `fill(&mut buf)` when `buf` is reused after the call).
        if arg_str.starts_with("&mut ")
            || self.ir_sig_arg_expects_mut_borrow(sig, arg_index)
            || self.callee_slot_emits_mut_borrow(callee_name, arg_index)
        {
            return arg_str.to_string();
        }
        if arg_str.ends_with(".clone()") || arg_str.starts_with('*') {
            return arg_str.to_string();
        }
        if arg_str.contains("std::mem::take(") {
            return arg_str.to_string();
        }
        // Indexing a non-Copy element into an emitted-owned formal is always an
        // invalid move (E0507). Must run *before* the analyzer-Borrowed →
        // `rust_shared_borrow` early return: Borrowed+owned-emit peel would leave
        // a bare `out[j]` move (P3.683 `item_less(out[j], out[j+1])`).
        if matches!(arg_expr, Expression::Index { .. }) {
            let emits_shared = [
                sig.name.as_str(),
                sig.name.rsplit("::").next().unwrap_or(&sig.name),
            ]
            .iter()
            .find_map(|key| {
                self.signature_registry
                    .get_signature(key)
                    .or_else(|| {
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(key))
                    })
                    .and_then(|s| s.emitted_rust_ref_params.as_ref())
                    .and_then(|flags| flags.get(param_idx).copied())
            })
            .unwrap_or_else(|| {
                sig.emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(param_idx).copied())
                    .unwrap_or_else(|| {
                        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            sig, param_idx,
                        )
                    })
            });
            let emitted_owned =
                crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    sig, param_idx,
                ) || Self::sig_arg_confirms_owned_emission(sig, arg_index);
            // Prefer emission contract over stale Borrowed analyzer flags.
            if !emits_shared || emitted_owned {
                if self.index_expression_is_copy_scalar(arg_expr) {
                    return arg_str.to_string();
                }
                let needs_clone = match self.infer_expression_type(arg_expr) {
                    None => !self.expression_is_copy(arg_expr),
                    Some(t) => {
                        let bare = match &t {
                            Type::Reference(inner) | Type::MutableReference(inner) => {
                                inner.as_ref()
                            }
                            other => other,
                        };
                        // Copy Custom aggregates (Vec3) must not clone.
                        !self.is_type_copy(bare)
                    }
                };
                if needs_clone {
                    let base =
                        crate::codegen::rust::expression_utilities::borrow_base_expr(arg_str);
                    return format!("{base}.clone()");
                }
            }
        }
        let preregistered_owned = self
            .preregistered_free_call_arg_emits_owned(callee_name, arg_index)
            || self.preregistered_free_call_arg_emits_owned(&sig.name, arg_index);
        let callee_wants_shared_ref = !preregistered_owned
            && (crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                sig, param_idx,
            ) || crate::ir::signature_bridge::call_site_expects_shared_borrow(sig, param_idx)
                || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, param_idx)
                || crate::codegen::rust::stdlib_method_traits::method_arg_expects_rust_str_ref_from_sig(
                    sig, arg_index,
                )
                || self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
                || self.callee_arg_expects_borrow_at_call(callee_name, arg_index)
                || (sig
                    .formal_param_type(param_idx)
                    .or_else(|| sig.param_types.get(param_idx))
                    .is_some_and(|t| matches!(t, Type::Reference(_)))
                    && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        sig, param_idx,
                    )));
        // Shared-ref formals reborrow — peel stale `.clone()` / `&x.clone()` via the
        // encoding helper (Connection reuse; non-text identifiers used to fall through
        // and preserve `conn.clone()`).
        if callee_wants_shared_ref {
            return crate::ir::target_encodings::rust_shared_borrow(arg_str);
        }
        // Runtime types without Clone (`Connection`) cannot be auto-cloned; reuse
        // must move or borrow. Never invent `.clone()` from reuse analysis.
        let formal_non_clone = sig
            .formal_param_type(param_idx)
            .or_else(|| sig.param_types.get(param_idx))
            .is_some_and(|t| self.type_is_runtime_non_clone(t));
        if formal_non_clone
            || matches!(
                arg_expr,
                Expression::Identifier { name, .. } if self.binding_is_runtime_non_clone(name)
            )
        {
            return arg_str.to_string();
        }
        if let Some(rewritten) = self.try_self_field_writeback_owned_arg(arg_expr, arg_str) {
            return rewritten;
        }
        if arg_str.ends_with(".to_string()") {
            let callee_wants_str_ref =
                crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, param_idx)
                    || crate::ir::signature_bridge::call_site_expects_shared_borrow(sig, param_idx)
                    || sig.string_ref_string_formal_for_arg(param_idx)
                    || sig.formal_param_type(param_idx).is_some_and(|t| {
                        crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                    });
            if callee_wants_str_ref {
                if crate::codegen::rust::string_utilities::is_genuine_non_literal_to_string_conversion(
                    arg_expr,
                ) || !self.to_string_suffix_is_redundant_text_coercion(arg_expr)
                {
                    return arg_str.to_string();
                }
                let base = arg_str.trim_end_matches(".to_string()");
                if let Expression::Identifier { name, .. } = arg_expr {
                    if self.emitted_rust_ref_formals.contains(name) {
                        return base.to_string();
                    }
                }
                return crate::codegen::rust::expression_utilities::borrow_base_expr(base)
                    .to_string();
            }
            return arg_str.to_string();
        }
        // `if !callee(mut_param)` then `{ mut_param.mutate() }` — owned formal in the
        // condition moves before the then-branch reuses the binding (list_unique / ReBAC).
        if self.in_if_condition {
            if let Expression::Identifier { name, .. } = arg_expr {
                if (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    sig, param_idx,
                ) || Self::sig_arg_confirms_owned_emission(sig, arg_index))
                    && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        sig, param_idx,
                    )
                    && self
                        .current_function_params
                        .iter()
                        .any(|p| p.name == *name && !self.is_type_copy(&p.type_))
                {
                    return format!("{arg_str}.clone()");
                }
            }
        }
        // Loop / map.values() bindings (`ach: &Achievement`) into owned `Vec::push` (P3.303).
        if matches!(arg_expr, Expression::Identifier { .. }) {
            let emits_shared = [
                sig.name.as_str(),
                sig.name.rsplit("::").next().unwrap_or(&sig.name),
            ]
            .iter()
            .find_map(|key| {
                self.signature_registry
                    .get_signature(key)
                    .or_else(|| {
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(key))
                    })
                    .and_then(|s| s.emitted_rust_ref_params.as_ref())
                    .and_then(|flags| flags.get(param_idx).copied())
            })
            .unwrap_or_else(|| {
                sig.emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(param_idx).copied())
                    .unwrap_or_else(|| {
                        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            sig, param_idx,
                        )
                    })
            });
            if !emits_shared {
                if let Expression::Identifier { name, .. } = arg_expr {
                    // P3.303: borrowed loop/map.values() elems into owned push.
                    if self.borrowed_iterator_vars.contains(name)
                        && !self.binding_is_copy_pass_by_value_scalar(name)
                        && !arg_str.ends_with(".clone()")
                    {
                        return format!("{arg_str}.clone()");
                    }
                    // Do NOT blanket-clone every non-Copy ident into owned slots.
                    // That undoes move+rebind writeback (`let got = recv_int(rx);
                    // rx = got.0`) and clones non-Clone Receivers (P3.310).
                    // Reuse cloning continues below via auto_clone + writeback.
                }
            }
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.match_arm_bindings.contains(name.as_str()) {
                let mut out = arg_str.to_string();
                if out.ends_with(".clone()") {
                    crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut out);
                }
                let expects_shared_text =
                    crate::ir::signature_bridge::call_site_wants_shared_text_ref(sig, param_idx);
                if expects_shared_text && !out.starts_with('&') {
                    out = format!("&{out}");
                }
                return out;
            }
            if (self.borrowed_iterator_vars.contains(name)
                || self
                    .local_var_types
                    .get(name)
                    .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_))))
                && self
                    .current_function_return_type
                    .as_ref()
                    .is_some_and(|rt| {
                        crate::codegen::rust::types::return_type_is_vec_of_shared_refs(Some(rt))
                    })
            {
                let mut out = arg_str.to_string();
                crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut out);
                return out;
            }
        }
        // Mut-ref formals must keep `&mut binding` — never append `.clone()`.
        if arg_str.starts_with("&mut ") {
            return arg_str.to_string();
        }
        // When reuse requires clone but a stale shared-borrow prefix was applied
        // (`&value` into owned `value: Value`), strip `&` and clone (regression-063).
        if arg_str.starts_with('&') {
            let callee_owned_emission =
                crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    sig, param_idx,
                ) || self.preregistered_free_call_arg_emits_owned(
                    &sig.name,
                    param_idx.saturating_sub(usize::from(sig.has_self_receiver_slot())),
                );
            let needs = match arg_expr {
                Expression::Identifier { name, .. } => {
                    self.local_binding_reused_after_current_statement(name)
                }
                Expression::FieldAccess { .. } | Expression::Index { .. } => {
                    self.auto_clone_analysis.as_ref().is_some_and(|analysis| {
                        Self::auto_clone_expr_path(arg_expr).is_some_and(|path| {
                            analysis
                                .needs_clone(&path, self.current_statement_idx)
                                .is_some()
                        })
                    })
                }
                _ => false,
            };
            if needs
                && callee_owned_emission
                && !crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                    &self.signature_registry,
                    &sig.name,
                    Some(sig),
                    param_idx.saturating_sub(usize::from(sig.has_self_receiver_slot())),
                )
            {
                let base = crate::codegen::rust::expression_utilities::borrow_base_expr(arg_str);
                // Copy unit enums / aggregates auto-copy — do not `.clone()`
                // after peeling a stale shared-borrow prefix (`&weather` → `weather`).
                let formal_ty = sig
                    .formal_param_type(param_idx)
                    .or_else(|| sig.param_types.get(param_idx));
                let skip = self.call_arg_is_copy_identity(arg_expr, formal_ty)
                    || matches!(
                        arg_expr,
                        Expression::Identifier { name, .. }
                            if self.binding_is_copy_pass_by_value_scalar(name)
                                || self.binding_name_is_copy(name)
                    );
                if !skip {
                    return format!("{base}.clone()");
                }
                return base.to_string();
            }
            let Some(ref analysis) = self.auto_clone_analysis else {
                return arg_str.to_string();
            };
            // Statement-local reuse only — `needs_clone_anywhere` falsely clones
            // discard-only / single-use owned args reused across calls (authz-reuse regression).
            let needs = match arg_expr {
                Expression::Identifier { name, .. } => analysis
                    .needs_clone(name, self.current_statement_idx)
                    .is_some(),
                Expression::FieldAccess { .. } | Expression::Index { .. } => {
                    Self::auto_clone_expr_path(arg_expr).is_some_and(|path| {
                        analysis
                            .needs_clone(&path, self.current_statement_idx)
                            .is_some()
                    })
                }
                _ => false,
            };
            if needs
                && callee_owned_emission
                && !crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                    &self.signature_registry,
                    &sig.name,
                    Some(sig),
                    param_idx.saturating_sub(usize::from(sig.has_self_receiver_slot())),
                )
            {
                let base = crate::codegen::rust::expression_utilities::borrow_base_expr(arg_str);
                // same Copy skip as the reuse branch above.
                let formal_ty = sig
                    .formal_param_type(param_idx)
                    .or_else(|| sig.param_types.get(param_idx));
                let skip = self.call_arg_is_copy_identity(arg_expr, formal_ty)
                    || matches!(
                        arg_expr,
                        Expression::Identifier { name, .. }
                            if self.binding_is_copy_pass_by_value_scalar(name)
                                || self.binding_name_is_copy(name)
                    );
                if !skip {
                    return format!("{base}.clone()");
                }
                return base.to_string();
            }
            return arg_str.to_string();
        }
        if matches!(
            sig.param_ownership.get(param_idx),
            Some(crate::analyzer::OwnershipMode::MutBorrowed)
        ) || sig
            .param_types
            .get(param_idx)
            .is_some_and(|t| matches!(t, Type::MutableReference(_)))
        {
            return arg_str.to_string();
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, param_idx)
                && self.caller_param_has_later_owned_formal_pass(name)
            {
                return self.append_clone_for_owned_non_copy_binding(name, arg_str);
            }
        }
        let Some(ref analysis) = self.auto_clone_analysis else {
            return arg_str.to_string();
        };
        // Statement-local reuse only (matches method-arg policy in arguments.rs).
        // `needs_clone_anywhere` covers stmt-index drift for multipass; writeback
        // detection must keep false clone sites off rebound bindings
        // (`let (row, id) = f(row); g(row)`).
        let needs = match arg_expr {
            Expression::Identifier { name, .. } => {
                // unit keywords are not bindings — multipass `needs_clone_anywhere`
                // on `"None"` yields `None.clone()` at unrelated push sites (tilemap/graph).
                if name == "None"
                    || name == "true"
                    || name == "false"
                    || name.ends_with("::None")
                    || crate::type_classification::is_enum_variant_constructor_path(name)
                    || crate::codegen::rust::expression_utilities::is_unit_constructor_rust_text(
                        arg_str,
                    )
                {
                    false
                } else {
                    let local = analysis
                        .needs_clone(name, self.current_statement_idx)
                        .is_some();
                    let anywhere =
                        crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            sig, param_idx,
                        ) && !self.binding_is_copy_pass_by_value_scalar(name)
                            && analysis.needs_clone_anywhere(name)
                            && !self.current_stmt_restores_binding_after_move(name);
                    let reused_owned =
                        crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            sig, param_idx,
                        ) && self.caller_owned_non_copy_formal(name)
                            && !self.binding_is_copy_pass_by_value_scalar(name)
                            && self.param_has_later_owned_formal_pass(
                                name,
                                self.current_statement_idx,
                            );
                    local || anywhere || reused_owned
                }
            }
            Expression::FieldAccess { .. } | Expression::Index { .. } => {
                // owned/by-value `self` (`mut self`, not `&mut self`) can
                // partial-move fields into owned formals. Prefer emit truth over
                // stale inferred_* mut-borrow flags from later field writes.
                if matches!(arg_expr, Expression::FieldAccess { .. })
                    && self.extract_root_identifier(arg_expr).as_deref() == Some("self")
                    && !self.emitted_rust_ref_formals.contains("self")
                    && !self.current_function_params.iter().any(|p| {
                        p.name == "self"
                            && matches!(p.type_, Type::Reference(_) | Type::MutableReference(_))
                    })
                {
                    false
                } else {
                    Self::auto_clone_expr_path(arg_expr).is_some_and(|path| {
                        if path == "None"
                            || path.ends_with(".None")
                            || path.ends_with("::None")
                            || crate::codegen::rust::expression_utilities::is_unit_constructor_rust_text(
                                arg_str,
                            )
                        {
                            return false;
                        }
                        let local = analysis
                            .needs_clone(&path, self.current_statement_idx)
                            .is_some();
                        // Statement-idx drift under multipass / nested blocks: same
                        // owned-formal fallback as bare identifiers (field multi-use).
                        let anywhere =
                            crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                sig, param_idx,
                            ) && analysis.needs_clone_anywhere(&path);
                        local || anywhere
                    })
                }
            }
            _ => false,
        };
        if needs {
            // Scalar Copy formals (i64/bool/…) need no clone; Copy aggregates/enums still do.
            let skip_clone = match arg_expr {
                Expression::Identifier { name, .. } => {
                    self.call_arg_is_copy_identity(
                        arg_expr,
                        sig.formal_param_type(param_idx)
                            .or_else(|| sig.param_types.get(param_idx)),
                    ) || self.binding_is_copy_pass_by_value_scalar(name)
                        || self
                            .current_function_params
                            .iter()
                            .find(|p| p.name == *name)
                            .is_some_and(|p| self.is_type_copy(&p.type_))
                        || self
                            .local_var_types
                            .get(name)
                            .is_some_and(|t| self.is_type_copy(t))
                }
                _ => {
                    self.expression_is_copy(arg_expr)
                        || self.call_arg_is_copy_identity(
                            arg_expr,
                            sig.formal_param_type(param_idx)
                                .or_else(|| sig.param_types.get(param_idx)),
                        )
                        || self.infer_expression_type(arg_expr).is_some_and(|t| {
                            let bare = match &t {
                                Type::Reference(inner) | Type::MutableReference(inner) => {
                                    inner.as_ref()
                                }
                                other => other,
                            };
                            self.is_type_copy(bare)
                        })
                }
            };
            if skip_clone {
                arg_str.to_string()
            } else {
                // Copy unit enums skip reuse clone even when copy_types_registry
                // lagged (analyzer `copy_structs` historically omitted enums).
                let unit_enum_copy = match arg_expr {
                    Expression::Identifier { name, .. } => self
                        .current_function_params
                        .iter()
                        .find(|p| p.name == *name)
                        .is_some_and(
                            |p| matches!(&p.type_, Type::Custom(n) if self.enum_is_unit_copy(n)),
                        )
                        || self.local_var_types.get(name.as_str()).is_some_and(
                            |t| matches!(t, Type::Custom(n) if self.enum_is_unit_copy(n)),
                        ),
                    _ => false,
                } || sig
                    .formal_param_type(param_idx)
                    .or_else(|| sig.param_types.get(param_idx))
                    .is_some_and(|t| matches!(t, Type::Custom(n) if self.enum_is_unit_copy(n)));
                if unit_enum_copy {
                    arg_str.to_string()
                } else {
                    format!("{arg_str}.clone()")
                }
            }
        } else if let Expression::Identifier { name, .. } = arg_expr {
            if self.caller_demoted_non_copy_formal_into_owned_callee(name)
                && !arg_str.ends_with(".clone()")
                && !arg_str.ends_with(".to_string()")
                && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    sig, param_idx,
                )
                && !crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, param_idx)
                && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    sig, param_idx,
                ) || crate::codegen::rust::signature_promotion::wj_registry_bare_owned_formal_slot(
                    sig, param_idx,
                ))
            {
                let is_text = self.current_function_params.iter().any(|p| {
                    p.name == *name
                        && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                });
                if is_text {
                    crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                        crate::codegen::rust::expression_utilities::borrow_base_expr(arg_str),
                    )
                } else {
                    let base =
                        crate::codegen::rust::expression_utilities::borrow_base_expr(arg_str);
                    format!("{base}.clone()")
                }
            } else {
                arg_str.to_string()
            }
        } else {
            arg_str.to_string()
        }
    }


    /// Enforce the ownership contract for a single call-site argument by computing
    /// actual vs expected safety types and applying the coercion (strip `&`, add `.clone()`, etc.).
    /// Signature-driven: explicit `&x` at call site → owned callee formal gets `*x` (Copy) or `x.clone()`.
    pub(crate) fn coerce_explicit_ref_for_owned_callee_arg(
        &self,
        arg_expr: &Expression<'ast>,
        mut arg_str: String,
        sig: Option<&crate::analyzer::FunctionSignature>,
        arg_index: usize,
    ) -> String {
        if !crate::codegen::rust::expression_helpers::is_reference_expression(arg_expr) {
            return arg_str;
        }
        let Some(sig) = sig else {
            return arg_str;
        };
        let callee_wants_borrow =
            sig.param_types
                .get(arg_index)
                .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
                || matches!(
            crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                sig, arg_index,
            ),
            crate::analyzer::OwnershipMode::Borrowed | crate::analyzer::OwnershipMode::MutBorrowed,
        );
        if callee_wants_borrow {
            return arg_str;
        }
        let formal_idx = sig.arg_param_index(arg_index);
        let callee_formal_is_copy = sig
            .formal_param_type(formal_idx)
            .or_else(|| sig.param_types.get(formal_idx))
            .is_some_and(|t| match t {
                Type::Reference(inner) | Type::MutableReference(inner) => self.is_type_copy(inner),
                other => self.is_type_copy(other),
            });
        // Undo erroneous `*(&x)` / `*&x` from legacy deref coercion on explicit borrows.
        while arg_str.starts_with('*') {
            arg_str = arg_str[1..].to_string();
        }
        if arg_str.ends_with(".clone()") {
            return arg_str;
        }
        if callee_formal_is_copy {
            // Explicit `&owned` / `(&owned)` → owned Copy formal: pass by value
            // (Rust auto-copies). Never emit `*owned` — that E0614s when `owned`
            // is already a value local (IR may have stripped `&` already).
            let mut s = arg_str.trim().to_string();
            if crate::ir::coercion::parens_wrap_whole(&s) {
                let inner = s[1..s.len() - 1].trim().to_string();
                if inner.starts_with('&') || inner.starts_with("&mut ") {
                    s = inner;
                }
            }
            return crate::codegen::rust::expression_utilities::borrow_base_expr(&s).to_string();
        }
        let inner = crate::codegen::rust::expression_utilities::borrow_base_expr(&arg_str);
        // Parenthesized unary refs from expression codegen: `(&x)`.
        let inner = if crate::ir::coercion::parens_wrap_whole(arg_str.trim()) {
            let peeled = arg_str.trim();
            let mid = peeled[1..peeled.len() - 1].trim();
            if mid.starts_with('&') || mid.starts_with("&mut ") {
                crate::codegen::rust::expression_utilities::borrow_base_expr(mid)
            } else {
                inner
            }
        } else {
            inner
        };
        format!("{inner}.clone()")
    }
}
