//! Register analyzed and AST formals of impl methods and free functions into the signature registry.

use crate::analyzer::*;
use crate::codegen::rust::type_analysis;
use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Parameter ownership for signature registration before bodies are emitted.
    /// Uses per-file IR when available (matches formal emission), not only `current_ir_function`.
    pub(in crate::codegen::rust) fn get_param_ownership_for_registration(
        &self,
        _func_name: &str,
        param_name: &str,
        analyzed: &AnalyzedFunction<'_>,
    ) -> Option<crate::analyzer::OwnershipMode> {
        if self.ir_cutover.ownership {
            if let Some(ir_fn) = &self.current_ir_function {
                if let Some(safety_ty) = ir_fn.param_types.get(param_name) {
                    return Some(
                        crate::codegen::rust::generator::owned_type_to_ownership_mode(
                            &safety_ty.ownership,
                        ),
                    );
                }
            }
        }
        analyzed.inferred_ownership.get(param_name).copied()
    }


    /// Register analyzed impl method signatures for call-site lookup (Self:: forward refs).
    pub(in crate::codegen::rust) fn register_impl_method_signature_from_analyzed(
        &mut self,
        impl_type: &str,
        func: &FunctionDecl<'ast>,
        analyzed: &AnalyzedFunction<'ast>,
    ) {
        let qualified = format!("{impl_type}::{}", func.name);
        let has_self_receiver = func.parameters.iter().any(|p| p.name == "self") || analyzed.inferred_ownership.contains_key("self"); // implicit `self` too
        let registry_sig = self.signature_registry.get_signature(&qualified);

        // Preregister/formal emission already converged emitted Rust contracts — do not downgrade.
        // Stale `Some([false, …])` from analyzer pre-registration must not block codegen refresh.
        if registry_sig
            .or_else(|| self.get_signature_with_global(&qualified))
            .is_some_and(|reg| {
                reg.emitted_rust_ref_params
                    .as_ref()
                    .is_some_and(|flags| flags.iter().any(|&f| f))
            })
        {
            return;
        }

        // Static methods: register analyzed signatures for call-site lookup, except when
        // body-inferred borrow would override an owned Copy formal (MannequinMesh::generate).
        if !has_self_receiver {
            if let Some(reg) = registry_sig {
                let skip_body_borrow_over_owned_copy = func.parameters.iter().enumerate().any(
                    |(idx, param)| {
                        if param.name == "self" {
                            return false;
                        }
                        let body_borrow = self
                            .get_param_ownership(&param.name, analyzed)
                            .is_some_and(|o| matches!(o, crate::analyzer::OwnershipMode::Borrowed));
                        body_borrow
                            && crate::codegen::rust::signature_promotion::param_type_is_owned_non_text(
                                reg, idx,
                            )
                            && reg
                                .formal_param_type(idx)
                                .is_some_and(crate::codegen::rust::type_analysis::is_copy_type)
                    },
                );
                if skip_body_borrow_over_owned_copy {
                    return;
                }
            }
        }

        let mut param_types = Vec::new();
        let mut formal_param_types = Vec::new();
        let mut param_ownership = Vec::new();

        for (idx, param) in func.parameters.iter().enumerate() {
            if param.name != "self" {
                let ast_owned_string =
                    crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                        && !matches!(param.type_, Type::Reference(_) | Type::MutableReference(_));
                let is_module_level = func.parent_type.is_none();

                let mut p_type = analyzed
                    .inferred_param_types
                    .get(idx)
                    .cloned()
                    .unwrap_or_else(|| param.type_.clone());

                let mut ownership = if has_self_receiver {
                    self.get_param_ownership_for_registration(&func.name, &param.name, analyzed)
                        .unwrap_or(crate::analyzer::OwnershipMode::Owned)
                } else {
                    self.get_param_ownership_for_registration(&func.name, &param.name, analyzed)
                        .or_else(|| {
                            registry_sig.and_then(|sig| sig.param_ownership.get(idx).copied())
                        })
                        .unwrap_or(crate::analyzer::OwnershipMode::Owned)
                };

                // AST Copy pass-by-value scalars (`i64`, `bool`, …) emit and register as Owned
                // even when stale body inference borrowed them for inner map-key calls.
                if !matches!(param.type_, Type::Reference(_) | Type::MutableReference(_))
                    && crate::type_classification::is_copy_pass_by_value_formal(&param.type_)
                {
                    ownership = crate::analyzer::OwnershipMode::Owned;
                    p_type = param.type_.clone();
                    self.inferred_borrowed_params.remove(&param.name);
                    self.str_ref_optimized_params.remove(&param.name);
                    self.emitted_rust_ref_formals.remove(&param.name);
                }

                // Module-level `string` formals stay owned unless discard/unused converges to `&str`.
                if ast_owned_string && is_module_level {
                    let discard_or_unused =
                        self.param_only_used_in_simple_or_tuple_discard(
                            func.body.as_slice(),
                            &param.name,
                        ) || self.str_ref_optimized_params.contains(&param.name)
                            || self.inferred_borrowed_params.contains(&param.name);
                    if !discard_or_unused {
                        p_type = param.type_.clone();
                        ownership = crate::analyzer::OwnershipMode::Owned;
                    } else {
                        ownership = crate::analyzer::OwnershipMode::Borrowed;
                        p_type = Type::Reference(Box::new(Type::Custom("str".to_string())));
                    }
                } else if let Some(reg) = registry_sig {
                    if let Some(formal) = reg.formal_param_type(idx) {
                        if crate::codegen::rust::types::is_windjammer_text_type(formal)
                            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
                            && is_module_level
                        {
                            let discard_or_unused =
                                self.param_only_used_in_simple_or_tuple_discard(
                                    func.body.as_slice(),
                                    &param.name,
                                ) || self.str_ref_optimized_params.contains(&param.name)
                                    || self.inferred_borrowed_params.contains(&param.name);
                            if !discard_or_unused {
                                p_type = formal.clone();
                                ownership = crate::analyzer::OwnershipMode::Owned;
                            }
                        }
                    }
                }

                if matches!(&p_type, Type::Reference(_)) && !ast_owned_string {
                    if !self.param_passes_to_wj_owned_sibling_call(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ) {
                        ownership = crate::analyzer::OwnershipMode::Borrowed;
                    }
                } else if matches!(&p_type, Type::MutableReference(_)) && !ast_owned_string {
                    ownership = crate::analyzer::OwnershipMode::MutBorrowed;
                }

                // Store/lookup facades keep owned non-Copy custom formals (regression-046),
                // except single-arg non-self owned forwards (`latest.has_key(key)` → `&Key` + clone).
                let keep_owned_facade =
                    self.param_keeps_owned_engine_key_facade(impl_type, param, func);

                // Emitted Rust formals follow body-inferred ownership; IR param_types can
                // lag as Owned for non-Copy user types (e.g. dogfood `Key` → `&Key` at call sites).
                if let Some(analyzed_own) = analyzed.inferred_ownership.get(&param.name) {
                    if matches!(
                        analyzed_own,
                        crate::analyzer::OwnershipMode::Borrowed
                            | crate::analyzer::OwnershipMode::MutBorrowed
                    ) && matches!(ownership, crate::analyzer::OwnershipMode::Owned)
                        && !type_analysis::is_copy_type(&p_type)
                        && !keep_owned_facade
                        && !self.param_passes_to_wj_owned_sibling_call(
                            func.body.as_slice(),
                            &param.name,
                            func,
                        )
                        && !self.param_has_forward_ref_keep_owned(
                            func.body.as_slice(),
                            &param.name,
                            func,
                        )
                        && !self.current_fn_mixed_forwarder_params.contains(&param.name)
                    {
                        ownership = *analyzed_own;
                    }
                }

                // Phase-2 str_ref emits `&str` in Rust — register Borrowed so static
                // `Self::helper(self.field)` call sites borrow instead of cloning fields.
                // Never demote solver/analyzer Owned (enum payload, struct field store).
                if self.str_ref_optimizable_param(analyzed, &param.name)
                    && !matches!(ownership, crate::analyzer::OwnershipMode::Owned)
                    && analyzed.inferred_ownership.get(&param.name)
                        != Some(&crate::analyzer::OwnershipMode::Owned)
                {
                    ownership = crate::analyzer::OwnershipMode::Borrowed;
                }

                if matches!(ownership, crate::analyzer::OwnershipMode::Owned)
                    && !type_analysis::is_copy_type(&p_type)
                    && !keep_owned_facade
                    && self.param_passed_to_borrowing_callee(func.body.as_slice(), &param.name, func)
                    && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
                    && !self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
                    // Enum/struct payload stores keep Owned — never demote to `&String`+clone.
                    && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                    // AsRef runtime forwards keep owned WJ `string` only when callees
                    // do not already expect a borrow (CSV while-index vs fs AsRef<Path>).
                    && !(crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                        && self.param_asref_runtime_forces_owned_formal(
                            func.body.as_slice(),
                            &param.name,
                            func,
                        ))
                {
                    ownership = crate::analyzer::OwnershipMode::Borrowed;
                }

                if keep_owned_facade {
                    ownership = crate::analyzer::OwnershipMode::Owned;
                    p_type = param.type_.clone();
                }

                if !has_self_receiver {
                    if let Some(reg) = registry_sig {
                        if let Some(formal_ty) = reg.param_types.get(idx) {
                            if matches!(ownership, crate::analyzer::OwnershipMode::Owned)
                                && !matches!(
                                    &p_type,
                                    Type::Reference(_) | Type::MutableReference(_)
                                )
                            {
                                p_type = formal_ty.clone();
                            }
                        }
                    }
                }

                if self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) {
                    ownership = crate::analyzer::OwnershipMode::Owned;
                    p_type = param.type_.clone();
                }

                let stored_type = match ownership {
                    crate::analyzer::OwnershipMode::Borrowed
                        if !matches!(&p_type, Type::Reference(_) | Type::MutableReference(_))
                            && !type_analysis::is_copy_type(&p_type) =>
                    {
                        if crate::codegen::rust::types::is_windjammer_text_type(&p_type) {
                            Type::Reference(Box::new(Type::Custom("str".into())))
                        } else {
                            Type::Reference(Box::new(p_type))
                        }
                    }
                    crate::analyzer::OwnershipMode::MutBorrowed
                        if !matches!(&p_type, Type::MutableReference(_)) =>
                    {
                        Type::MutableReference(Box::new(p_type))
                    }
                    _ => p_type,
                };
                param_types.push(stored_type);
                formal_param_types.push(param.type_.clone());
                param_ownership.push(ownership);
            }
        }

        let forwarding_borrow_params: Vec<bool> = func
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| {
                self.param_only_used_as_call_argument(func.body.as_slice(), &p.name, func)
                    && self.param_passed_to_borrowing_callee(func.body.as_slice(), &p.name, func)
            })
            .collect();

        let string_ref_string_formal_params: Vec<bool> = func
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| {
                self.param_passed_to_slice_search_string_elem(func.body.as_slice(), &p.name, func)
            })
            .collect();

        let self_ownership = if has_self_receiver {
            analyzed
                .inferred_ownership
                .get("self")
                .copied()
                .unwrap_or(crate::analyzer::OwnershipMode::Borrowed)
        } else {
            crate::analyzer::OwnershipMode::Owned
        };
        let signature = crate::codegen::rust::generator::MethodSignature {
            receiver_type: impl_type.to_string(),
            method_name: func.name.clone(),
            param_types,
            formal_param_types,
            param_ownership,
            return_type: func.return_type.clone(),
            has_self_receiver,
            self_ownership,
            forwarding_borrow_params,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: Some(string_ref_string_formal_params),
        };

        self.register_method_signature(signature);
    }


    /// After prepare, align method registry with inferred borrows (emitted `&Key`, `&str`, etc.).
    pub(in crate::codegen::rust) fn sync_method_registry_from_inferred_borrows(
        &mut self,
        func: &FunctionDecl<'ast>,
        analyzed: &AnalyzedFunction<'ast>,
    ) {
        let Some(impl_type) = self.current_struct_name.clone() else {
            return;
        };
        let borrow_flags: Vec<bool> = func
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|param| {
                if self.is_type_copy(&param.type_)
                    && !crate::type_classification::is_copy_pass_by_value_formal(&param.type_)
                {
                    return false;
                }
                let forwarded =
                    self.param_passed_to_borrowing_callee(func.body.as_slice(), &param.name, func);
                let owning = self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param.name,
                    func,
                );
                if owning
                    || self.current_fn_mixed_forwarder_params.contains(&param.name)
                    || self.param_has_forward_ref_keep_owned(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                    || (self.param_keeps_owned_engine_key_facade(&impl_type, param, func)
                        && !self.param_only_used_via_field_or_index_projection(
                            func.body.as_slice(),
                            &param.name,
                        ))
                {
                    return false;
                }
                if !forwarded
                    && !self.param_used_as_read_operand(func.body.as_slice(), &param.name)
                    && !self.inferred_borrowed_params.contains(&param.name)
                    && !self.str_ref_optimized_params.contains(&param.name)
                {
                    return false;
                }
                self.inferred_borrowed_params.contains(&param.name)
                    || self
                        .get_param_ownership(&param.name, analyzed)
                        .is_some_and(|o| matches!(o, crate::analyzer::OwnershipMode::Borrowed))
                    || analyzed
                        .inferred_ownership
                        .get(&param.name)
                        .is_some_and(|o| matches!(o, crate::analyzer::OwnershipMode::Borrowed))
                    || self.param_used_as_read_operand(func.body.as_slice(), &param.name)
                    || self.str_ref_optimized_params.contains(&param.name)
            })
            .collect();
        let Some(methods) = self.method_signatures_by_type.get_mut(&impl_type) else {
            return;
        };
        let Some(sig) = methods.get_mut(func.name.as_str()) else {
            return;
        };
        let mut param_idx = 0;
        for param in &func.parameters {
            if param.name == "self" {
                continue;
            }
            if param_idx >= sig.param_types.len() {
                break;
            }
            let should_borrow = borrow_flags.get(param_idx).copied().unwrap_or(false);
            if should_borrow && !matches!(sig.param_types[param_idx], Type::Reference(_)) {
                sig.param_types[param_idx] = Type::Reference(Box::new(param.type_.clone()));
                if param_idx < sig.param_ownership.len() {
                    sig.param_ownership[param_idx] = crate::analyzer::OwnershipMode::Borrowed;
                }
            } else if self.inferred_mut_borrowed_params.contains(&param.name)
                && !crate::type_classification::is_copy_pass_by_value_formal(&param.type_)
                && !matches!(sig.param_types[param_idx], Type::MutableReference(_))
            {
                sig.param_types[param_idx] = Type::MutableReference(Box::new(param.type_.clone()));
                if param_idx < sig.param_ownership.len() {
                    sig.param_ownership[param_idx] = crate::analyzer::OwnershipMode::MutBorrowed;
                }
            }
            param_idx += 1;
        }
    }

    /// WJ AST formals for free functions (authoritative before registry convergence).
    pub(in crate::codegen::rust) fn register_free_function_ast_formals(
        &mut self,
        func: &FunctionDecl<'ast>,
        analyzed: Option<&crate::analyzer::AnalyzedFunction<'ast>>,
    ) {
        let formals: Vec<Type> = func.parameters.iter().map(|p| p.type_.clone()).collect();
        let field_written: Vec<bool> = func
            .parameters
            .iter()
            .map(|p| {
                self.param_has_field_or_index_write(func.body.as_slice(), &p.name)
                    || analyzed.is_some_and(|af| {
                        af.field_mutated_parameters.contains(&p.name)
                            || af.mutated_parameters.contains(&p.name)
                            || matches!(
                                af.inferred_ownership.get(&p.name),
                                Some(crate::analyzer::OwnershipMode::MutBorrowed)
                            )
                    })
            })
            .collect();
        self.free_function_ast_formal_param_types
            .insert(func.name.clone(), formals);
        self.free_function_ast_param_field_written
            .insert(func.name.clone(), field_written);
    }


    /// True when WJ AST declares a bare owned formal at `arg_index` (owned `string` or bare
    /// non-text Custom). Field-mutated formals return false (emit `&mut`, not owned).
    ///
    /// Emit-truth wins: when same-file preregistration demoted the slot to `&str` / `&T`
    /// (`resolve_token(authorization: &str)`), AST `string` must not force an owned
    /// call-site pass (P3.532 / auth-api `profile` → `resolve_token`).
    pub(in crate::codegen::rust) fn free_function_ast_arg_is_owned_wj_formal(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        if self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index) {
            return false;
        }
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        for key in [callee_name, simple] {
            if let Some(formals) = self.free_function_ast_formal_param_types.get(key) {
                if let Some(t) = formals.get(arg_index) {
                    if self
                        .free_function_ast_param_field_written
                        .get(key)
                        .and_then(|flags| flags.get(arg_index))
                        .copied()
                        == Some(true)
                    {
                        return false;
                    }
                    return (crate::codegen::rust::types::is_windjammer_text_type(t)
                        && !matches!(t, Type::Reference(_) | Type::MutableReference(_)))
                        || crate::codegen::rust::signature_promotion::wj_ast_bare_owned_non_text_type(
                            t,
                        );
                }
            }
        }
        false
    }


    /// WJ AST formals for sibling methods (authoritative before registry convergence).
    pub(in crate::codegen::rust) fn register_impl_ast_method_formals(
        &mut self,
        struct_name: &str,
        func: &FunctionDecl<'ast>,
    ) {
        let formals: Vec<Type> = func
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| p.type_.clone())
            .collect();
        let field_written: Vec<bool> = func
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| self.param_has_field_or_index_write(func.body.as_slice(), &p.name))
            .collect();
        self.struct_method_ast_formal_param_types
            .entry(struct_name.to_string())
            .or_default()
            .insert(func.name.clone(), formals);
        self.struct_method_ast_param_field_written
            .entry(struct_name.to_string())
            .or_default()
            .insert(func.name.clone(), field_written);
        // Lookup facades (get-style): owned non-Copy custom formals read via field access.
        for param in &func.parameters {
            if param.name == "self" || self.is_type_copy(&param.type_) {
                continue;
            }
            if !matches!(&param.type_, Type::Custom(_)) {
                continue;
            }
            if matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_)) {
                continue;
            }
            if self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
                && self.param_only_used_as_call_argument(func.body.as_slice(), &param.name, func)
            {
                self.struct_has_owned_key_sibling_wrapper
                    .insert(struct_name.to_string());
            }
            if self.param_only_used_as_call_argument(func.body.as_slice(), &param.name, func) {
                continue;
            }
            // Only real field projections (`key.bytes`) mark lookup facades.
            // Method receivers (`grid.is_solid()`) are not key-field lookups — treating
            // them as such blocked borrow demotion for static passthrough
            // (`FpsCamera::update` → `&VoxelGrid`).
            if Self::expression_mentions_field_access_of(func.body.as_slice(), &param.name) {
                self.struct_has_owned_key_field_lookup
                    .insert(struct_name.to_string());
            }
        }
    }
}
