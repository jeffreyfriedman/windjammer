//! Per-function analysis: inherent and trait impl bodies, signatures for codegen.

use std::collections::{HashMap, HashSet};

use crate::auto_clone::AutoCloneAnalysis;
use crate::parser::*;

use super::{written_params::writes_through,
    AnalyzedFunction, Analyzer, FunctionSignature, OwnershipMode,
    SignatureRegistry,
};

impl<'ast> Analyzer<'ast> {
    /// All methods for `type_name` across every `impl` block in the program (including inherent + trait impls).
    /// Used so `self.helper()` in `impl Trait for T` resolves `helper` from `impl T` on the same type.
    pub(crate) fn merged_impl_methods_for_type(
        program: &Program<'ast>,
        type_name: &str,
    ) -> HashMap<String, FunctionDecl<'ast>> {
        let type_base = type_name.split('<').next().unwrap_or(type_name);
        let mut merged = HashMap::new();
        Self::collect_impl_methods_recursive(&program.items, type_base, &mut merged);
        merged
    }

    pub(crate) fn collect_impl_methods_recursive(
        items: &[Item<'ast>],
        type_base: &str,
        merged: &mut HashMap<String, FunctionDecl<'ast>>,
    ) {
        for item in items {
            match item {
                Item::Impl { block, .. } => {
                    let block_base = block
                        .type_name
                        .split('<')
                        .next()
                        .unwrap_or(&block.type_name);
                    if block_base == type_base {
                        for f in &block.functions {
                            merged.insert(f.name.clone(), f.clone());
                        }
                    }
                }
                Item::Mod { items: inner, .. } => {
                    Self::collect_impl_methods_recursive(inner, type_base, merged);
                }
                _ => {}
            }
        }
    }

    /// Analyze a function within an impl block (has access to other methods for cross-method analysis)
    pub(crate) fn analyze_function_in_impl(
        &mut self,
        func: &FunctionDecl<'ast>,
        impl_block: &crate::parser::ast::ImplBlock<'ast>,
        program: &Program<'ast>,
        registry: &SignatureRegistry,
    ) -> Result<AnalyzedFunction<'ast>, String> {
        // Same-type impl merge: trait impl methods can call inherent helpers on the same type.
        self.enter_impl_body(impl_block, program);
        let mut analyzed = self.analyze_function(func, registry)?;

        // Inherent impls: `for x in self.field` + `x.foo()` where `foo` is `&mut self` on a trait object
        // requires `&mut self` on the outer method (codegen emits `&mut self.field`).
        if impl_block.trait_name.is_none() {
            self.maybe_upgrade_self_for_dispatch_for_loops(
                &mut analyzed,
                func,
                impl_block.type_name.as_str(),
                program,
                registry,
            );
        } else if let Some(self_own) = analyzed.inferred_ownership.get("self").copied() {
            // Trait impl merge: readonly forwarding wrappers must not upgrade the trait contract.
            if matches!(self_own, OwnershipMode::MutBorrowed)
                && !self.trait_impl_body_mutates_self_fields(func, registry)
            {
                analyzed
                    .inferred_ownership
                    .insert("self".to_string(), OwnershipMode::Borrowed);
            }
        }

        // Clear impl block after analysis
        self.leave_impl_body();

        Ok(analyzed)
    }

    /// Infer `self` receiver ownership for impl methods. Windjammer always writes bare
    /// `self` in source; codegen maps to `&self`, `&mut self`, or owned `self`.
    pub(super) fn infer_impl_self_receiver_ownership(
        &self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
    ) -> OwnershipMode {
        let mut visited = HashSet::new();
        self.infer_impl_self_receiver_ownership_inner(func, registry, &mut visited)
    }

    /// Inner inference with cycle detection (`a` → `b` → `a` must not recurse infinitely).
    pub(super) fn infer_impl_self_receiver_ownership_inner(
        &self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
        visited: &mut HashSet<String>,
    ) -> OwnershipMode {
        if !visited.insert(func.name.clone()) {
            return OwnershipMode::Borrowed;
        }

        // Multiple recursive `self.method(...)` calls cannot take owned `self`.
        // But read-only recursion should get `&self`, not `&mut self`.
        // Let the normal analysis run and only prevent Owned at the end.
        let has_multi_recursive = self.count_self_method_calls(func, func.name.as_str()) >= 2;

        if func.is_extern && func.body.is_empty() && func.parent_type.is_some() {
            return OwnershipMode::MutBorrowed;
        }

        let modifies_fields =
            self.function_modifies_self_fields_with_registry(func, Some(registry));
        let returns_self = self.function_returns_self(func);
        let body_moves_fields = self.function_body_moves_non_copy_self_fields(func, Some(registry));
        let snapshot_factory = self.function_returns_new_instance_from_self_fields(func);

        let consumes_self = if has_multi_recursive {
            false
        } else {
            body_moves_fields || self.function_moves_self_into_return(func)
                || (!snapshot_factory
                    && (returns_self
                        || self.function_body_consumes_bare_self(func)
                        || self.function_calls_consuming_method_on_self_with_visited(
                            func, registry, visited,
                        )
                        || self.function_calls_explicit_owned_self_method(func, registry)
                        || self.function_matches_on_self(func)
                        || self.function_consumes_self_field_elements(func, Some(registry))))
        };
        let calls_owned_on_self = if has_multi_recursive {
            false
        } else {
            self.function_calls_consuming_method_on_self_with_visited(func, registry, visited)
                || self.function_calls_explicit_owned_self_method(func, registry)
        };
        let mut mutating_call_visited = HashSet::new();
        let calls_mutating = self.function_calls_mutating_self_methods_with_registry(
            func,
            Some(registry),
            &mut mutating_call_visited,
        );
        self.resolve_impl_self_receiver_ownership(
            func,
            modifies_fields,
            returns_self,
            body_moves_fields,
            consumes_self,
            calls_mutating,
            calls_owned_on_self,
        )
    }

    pub(super) fn resolve_impl_self_receiver_ownership(
        &self,
        func: &FunctionDecl<'ast>,
        modifies_fields: bool,
        _returns_self: bool,
        _body_moves_fields: bool,
        consumes_self: bool,
        calls_mutating: bool,
        calls_owned_on_self: bool,
    ) -> OwnershipMode {
        // In-place mutation → &mut self, not owned self — including `returns self` builders
        // (`append_edge`: mutates `self.buffer` then returns `self`).
        // Skip when the method calls another method with owned `self` (evaluate → evaluate_node).
        // A non-Copy field read out of a mutated `self` is cloned at the read (C5: the receiver stays `&mut`).
        if (modifies_fields || calls_mutating) && !calls_owned_on_self {
            return OwnershipMode::MutBorrowed;
        }

        if consumes_self {
            OwnershipMode::Owned
        } else if modifies_fields || calls_mutating {
            OwnershipMode::MutBorrowed
        } else if self.is_used_in_binary_op("self", &func.body) || self.copy_value_method_returning_own_type(func) {
            OwnershipMode::Owned
        } else {
            OwnershipMode::Borrowed
        }
    }

    /// Parameters returned, returned through a field, or written through a field, each judged on the part of the
    /// body where the name still denotes the parameter.
    fn param_return_and_field_facts(&self, func: &FunctionDecl<'ast>) -> (HashSet<String>, HashSet<String>, HashSet<String>) {
        let (mut returned, mut extract, mut field_mutated) = (HashSet::new(), HashSet::new(), HashSet::new());
        for param in &func.parameters {
            let live_body = Self::param_live_body(&param.name, &func.body);
            let body = &*live_body;
            if self.is_returned(&param.name, body) {
                returned.insert(param.name.clone());
            }
            if self.is_field_extract_returned(&param.name, body) {
                extract.insert(param.name.clone());
            }
            if self.is_field_mutated(&param.name, body) {
                field_mutated.insert(param.name.clone());
            }
        }
        (returned, extract, field_mutated)
    }

    /// A Copy type's method that produces a new value of the same type (`fn double(self) -> Point`) takes
    /// `self` by value: free for Copy, and the receiver mode its callers read.
    fn copy_value_method_returning_own_type(&self, func: &FunctionDecl<'ast>) -> bool {
        let Some(parent) = func.parent_type.as_deref() else { return false };
        let own = matches!(&func.return_type, Some(Type::Custom(n)) if n == "Self" || n == parent);
        own && self.is_copy_type(&Type::Custom(parent.to_string()))
    }

    pub(crate) fn analyze_function(
        &mut self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
    ) -> Result<AnalyzedFunction<'ast>, String> {
        let mut inferred_ownership = HashMap::new();
        self.enter_type_bounds(func);

        let is_game_decorator = func.decorators.iter().any(|d| d.kind().is_some_and(DecoratorKind::is_game_lifecycle));
        let is_render3d = func.decorators.iter().any(|d| d.is(DecoratorKind::Render3d));

        // THE WINDJAMMER WAY: Auto-Self Inference
        // If a method uses `self` in its body but doesn't declare it as a parameter,
        // automatically infer and add it.
        let declares_self = func.parameters.iter().any(|p| p.name == "self");
        let uses_self = self.function_uses_identifier("self", &func.body);

        if uses_self && !declares_self {
            // Auto-infer self ownership based on usage
            let modifies_fields =
                self.function_modifies_self_fields_with_registry(func, Some(registry));
            let returns_self = self.function_returns_self(func);
            let body_moves_fields =
                self.function_body_moves_non_copy_self_fields(func, Some(registry));
            let snapshot_factory = self.function_returns_new_instance_from_self_fields(func);

            let consumes_self = body_moves_fields || self.function_moves_self_into_return(func)
                || (!snapshot_factory
                    && (returns_self
                        || self.function_body_consumes_bare_self(func)
                        || self.function_calls_consuming_method_on_self(func, registry)
                        || self.function_calls_explicit_owned_self_method(func, registry)
                        || self.function_matches_on_self(func)
                        || self.function_consumes_self_field_elements(func, Some(registry))));
            let mut mutating_call_visited = HashSet::new();
            let calls_mutating = self.function_calls_mutating_self_methods_with_registry(
                func,
                Some(registry),
                &mut mutating_call_visited,
            );
            let calls_owned_on_self = self.function_calls_consuming_method_on_self(func, registry)
                || self.function_calls_explicit_owned_self_method(func, registry);
            let self_ownership = self.resolve_implicit_self_receiver_ownership(
                func,
                modifies_fields,
                returns_self,
                body_moves_fields,
                consumes_self,
                calls_mutating,
                calls_owned_on_self,
            );

            // Store inferred self ownership
            inferred_ownership.insert("self".to_string(), self_ownership);
        }

        // Analyze each parameter to infer ownership mode
        for (i, param) in func.parameters.iter().enumerate() {
            let live_body = Self::param_live_body(&param.name, &func.body);
            let body = &*live_body;
            let mode = match param.ownership {
                OwnershipHint::Owned => {
                    // Windjammer writes `self` without & — in impl methods, infer receiver
                    // ownership from body usage (distance(self) → &self, not owned self).
                    if param.name == "self" && func.parent_type.is_some() {
                        self.infer_impl_self_receiver_ownership(func, registry)
                    } else if func.parent_type.is_some()
                        && !self.is_copy_type(&param.type_)
                        && self.is_field_access_only_param_usage(&param.name, body)
                        && !self.is_only_hashmap_lookup_key_param(&param.name, body, func)
                    {
                        // Read-only field chains (e.g. key.bytes.len()) → &Key at API and registry.
                        self.infer_parameter_ownership(
                            &param.name,
                            &param.type_,
                            body,
                            &func.return_type,
                            registry,
                            &func.name,
                            func,
                        )?
                    } else if func.parent_type.is_none()
                        && self.is_field_access_only_param_usage(&param.name, body)
                        && !self.is_only_hashmap_lookup_key_param(&param.name, body, func)
                    {
                        // Free helpers (e.g. replay_to_lsn, keys_equal) with readonly field
                        // access emit borrowed formals; IR/analyzer stay aligned.
                        self.infer_parameter_ownership(
                            &param.name,
                            &param.type_,
                            body,
                            &func.return_type,
                            registry,
                            &func.name,
                            func,
                        )?
                    } else {
                        // Body-driven inference for all other params (readonly Vec via `.len()` /
                        // `[i]`, passthrough wrappers, consuming moves). Forcing Owned here
                        // skipped inference and broke read-only `data: Vec<f32>` → `&Vec<f32>`.
                        self.infer_parameter_ownership(
                            &param.name,
                            &param.type_,
                            body,
                            &func.return_type,
                            registry,
                            &func.name,
                            func,
                        )?
                    }
                }
                OwnershipHint::Mut => {
                    if Self::is_generic_type_param(&param.type_)
                        && !crate::parser::edit_marker::is_edit_parameter(param)
                    {
                        OwnershipMode::Owned
                    } else {
                        OwnershipMode::MutBorrowed
                    }
                }
                OwnershipHint::Ref => {
                    // SMART FIX: If user wrote &self but function modifies fields, upgrade to &mut self
                    // This prevents a common user error
                    if param.name == "self"
                        && self.function_modifies_self_fields_with_registry(func, Some(registry))
                    {
                        OwnershipMode::MutBorrowed
                    } else {
                        OwnershipMode::Borrowed
                    }
                }
                OwnershipHint::Inferred => {
                    // Special case: Game decorator functions always take &mut for first parameter (game state)
                    if is_game_decorator && i == 0 {
                        OwnershipMode::MutBorrowed
                    } else if is_render3d && i == 2 {
                        // Special case: @render3d functions take &mut for camera parameter (3rd param)
                        OwnershipMode::MutBorrowed
                    } else if param.name == "self" {
                        if func.parent_type.is_some() {
                            self.infer_impl_self_receiver_ownership(func, registry)
                        } else if func.is_extern && func.body.is_empty() {
                            OwnershipMode::MutBorrowed
                        } else {
                            let modifies_fields = self
                                .function_modifies_self_fields_with_registry(func, Some(registry));
                            let returns_self = self.function_returns_self(func);
                            let snapshot_factory =
                                self.function_returns_new_instance_from_self_fields(func);

                            let consumes_self = self.function_body_moves_non_copy_self_fields(func, Some(registry)) || self.function_moves_self_into_return(func)
                                || (!snapshot_factory
                                    && (returns_self
                                        || self.function_body_consumes_bare_self(func)
                                        || self.function_calls_consuming_method_on_self(
                                            func, registry,
                                        )
                                        || self.function_calls_explicit_owned_self_method(
                                            func, registry,
                                        )
                                        || self.function_matches_on_self(func)
                                        || self.function_consumes_self_field_elements(
                                            func,
                                            Some(registry),
                                        )));
                            if consumes_self {
                                OwnershipMode::Owned
                            } else if modifies_fields {
                                OwnershipMode::MutBorrowed
                            } else if self.is_used_in_binary_op("self", body) {
                                OwnershipMode::Owned
                            } else {
                                OwnershipMode::Borrowed
                            }
                        }
                    } else {
                        // For Copy types, check if they're mutated first
                        // Mutated Copy types should be &mut, not Owned
                        let is_copy = self.is_copy_type(&param.type_);

                        if param.is_mutable {
                            // Explicit `mut param: T` is an owned binding; call sites add &mut when needed.
                            OwnershipMode::Owned
                        } else if is_copy {
                            let mutated = self.is_mutated(
                                &param.name,
                                body,
                                registry,
                                Some(&param.type_),
                            );
                            let passthrough_mut = matches!(
                                self.infer_passthrough_ownership(
                                    &param.name,
                                    &param.type_,
                                    body,
                                    registry,
                                    &func.name,
                                    func,
                                ),
                                Some(OwnershipMode::MutBorrowed)
                            );
                            if crate::debug_env::enabled("WJ_DEBUG_OWNERSHIP") {
                                eprintln!(
                                    "  [OWNERSHIP-COPY] {} in {}: is_copy=true mutated={} passthrough_mut={} (type: {:?})",
                                    param.name, func.name, mutated, passthrough_mut, param.type_
                                );
                            }
                            if (mutated || passthrough_mut)
                                && !self.is_returned(&param.name, body)
                            {
                                OwnershipMode::MutBorrowed
                            } else {
                                self.infer_parameter_ownership(
                                    &param.name,
                                    &param.type_,
                                    body,
                                    &func.return_type,
                                    registry,
                                    &func.name,
                                    func,
                                )?
                            }
                        } else {
                            // Perform inference based on usage in function body
                            let inferred_mode = self.infer_parameter_ownership(
                                &param.name,
                                &param.type_,
                                body,
                                &func.return_type,
                                registry,
                                &func.name,
                                func,
                            )?;

                            // DEBUG: Log ownership inference for non-Copy parameters
                            if crate::debug_env::enabled("WJ_DEBUG_OWNERSHIP") {
                                eprintln!(
                                    "  [OWNERSHIP] {} in {}: {:?} (type: {:?})",
                                    param.name, func.name, inferred_mode, param.type_
                                );
                            }

                            inferred_mode
                        }
                    }
                }
            };

            inferred_ownership.insert(param.name.clone(), mode);
        }

        // During multipass convergence, skip expensive optimization detectors.
        // Only ownership inference matters for convergence; codegen-only
        // optimizations run in the final pass.
        let (
            clone_optimizations,
            struct_mapping_optimizations,
            string_optimizations,
            assignment_optimizations,
            defer_drop_optimizations,
            auto_clone_analysis,
            mutated_variables,
            mutated_parameters,
            returned_parameters,
            field_extract_parameters,
            field_mutated_parameters,
            const_static_optimizations,
            smallvec_optimizations,
            cow_optimizations,
            cache_locality,
            mut str_ref_optimizable_params,
        ) = if self.convergence_only {
            // str_ref analysis is cheap and affects signatures (param_types change
            // from String to &str), so it MUST run during convergence.
            // Only skip the truly expensive codegen-only optimizations.
            let str_ref_optimizable_params =
                self.analyze_str_ref_optimizable_params(func, registry);
            let mut str_ref_optimizable_params = str_ref_optimizable_params;
            for param in &func.parameters {
                let live_body = Self::param_live_body(&param.name, &func.body);
                let body = &*live_body;
                if self.param_used_in_consuming_string_concat_expression(&param.name, body) {
                    str_ref_optimizable_params.remove(&param.name);
                    inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                }
            }
            // `analyze_str_ref_optimizable_params` already dropped stored, returned,
            // and concat formals. A prior Owned default must not erase that `&str`
            // decision (`println!("{}", s)` was staying `String` + `.to_string()`).
            for name in &str_ref_optimizable_params {
                if inferred_ownership.get(name) == Some(&OwnershipMode::Owned) {
                    inferred_ownership.insert(name.clone(), OwnershipMode::Borrowed);
                }
            }
            str_ref_optimizable_params
                .retain(|name| inferred_ownership.get(name) != Some(&OwnershipMode::Owned));
            let (returned_parameters, field_extract_parameters, field_mutated_parameters) = self.param_return_and_field_facts(func);
            (
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                AutoCloneAnalysis::default(),
                HashSet::new(),
                // Nothing else in this pass says a bound-typed formal is lent (it is `Owned` above).
                self.written_parameters(func, registry, |p| Self::is_generic_type_param(&p.type_)),
                returned_parameters,
                field_extract_parameters,
                field_mutated_parameters,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                super::CacheLocalityAnalysis::default(),
                str_ref_optimizable_params,
            )
        } else {
            let clone_optimizations = self.detect_unnecessary_clones(func);
            let struct_mapping_optimizations = self.detect_struct_mappings(func);
            let string_optimizations = self.detect_string_optimizations(func);
            let assignment_optimizations = self.detect_assignment_optimizations(func);
            let defer_drop_optimizations = self.detect_defer_drop_opportunities(func, registry);
            let auto_clone_analysis =
                AutoCloneAnalysis::analyze_function_with_registry(func, Some(registry));

            self.track_mutations(&func.body, registry);
            let mutated_variables = self.mutated_variables.clone();

            let mutated_parameters = self.written_parameters(func, registry, |_| true);
            let (returned_parameters, field_extract_parameters, field_mutated_parameters) = self.param_return_and_field_facts(func);

            let const_static_optimizations = Vec::new();
            let smallvec_optimizations = Vec::new();
            let cow_optimizations = Vec::new();
            let cache_locality = super::CacheLocalityAnalysis::default();
            let str_ref_optimizable_params =
                self.analyze_str_ref_optimizable_params(func, registry);
            let mut str_ref_optimizable_params = str_ref_optimizable_params;
            for param in &func.parameters {
                let live_body = Self::param_live_body(&param.name, &func.body);
                let body = &*live_body;
                if self.param_used_in_consuming_string_concat_expression(&param.name, body) {
                    str_ref_optimizable_params.remove(&param.name);
                    inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                }
            }
            // `analyze_str_ref_optimizable_params` already dropped stored, returned,
            // and concat formals. A prior Owned default must not erase that `&str`
            // decision (`println!("{}", s)` was staying `String` + `.to_string()`).
            for name in &str_ref_optimizable_params {
                if inferred_ownership.get(name) == Some(&OwnershipMode::Owned) {
                    inferred_ownership.insert(name.clone(), OwnershipMode::Borrowed);
                }
            }
            str_ref_optimizable_params
                .retain(|name| inferred_ownership.get(name) != Some(&OwnershipMode::Owned));

            (
                clone_optimizations,
                struct_mapping_optimizations,
                string_optimizations,
                assignment_optimizations,
                defer_drop_optimizations,
                auto_clone_analysis,
                mutated_variables,
                mutated_parameters,
                returned_parameters,
                field_extract_parameters,
                field_mutated_parameters,
                const_static_optimizations,
                smallvec_optimizations,
                cow_optimizations,
                cache_locality,
                str_ref_optimizable_params,
            )
        };

        Self::reconcile_inferred_ownership_with_mutations(
            &mut inferred_ownership,
            func,
            &mutated_parameters,
            &returned_parameters,
            &field_mutated_parameters,
        );

        // Module helpers: plain `string` formals are owned `String` unless str_ref-optimized
        // or already inferred as read-only Borrowed (&str). HashMap key-only params use
        // owned `String` at the API boundary with borrow at `.get()` call sites.
        if func.parent_type.is_none() {
            for param in &func.parameters {
                let live_body = Self::param_live_body(&param.name, &func.body);
                let body = &*live_body;
                if Self::trait_param_is_owned_string(&param.type_) {
                    if param.pins_str_ref() {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Borrowed);
                        str_ref_optimizable_params.insert(param.name.clone());
                        continue;
                    }
                    if param.pins_string_ref() {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Borrowed);
                        str_ref_optimizable_params.remove(&param.name);
                        continue;
                    }
                    if self.module_string_in_mutual_recursion_owned_contract(
                        &param.name,
                        func,
                        registry,
                    ) {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                        str_ref_optimizable_params.remove(&param.name);
                        continue;
                    }
                }
                if Self::trait_param_is_owned_string(&param.type_)
                    && (!str_ref_optimizable_params.contains(&param.name)
                        || (func.is_pub
                            && self.param_used_in_consuming_string_concat_expression(
                                &param.name,
                                body,
                            )))
                {
                    if self.string_param_consumed_owned(&param.name, body, registry) {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                        str_ref_optimizable_params.remove(&param.name);
                        continue;
                    }
                    if self.param_needs_string_ref(&param.name, body, registry) {
                        if func.is_pub
                            && self.param_used_in_consuming_string_concat_expression(
                                &param.name,
                                body,
                            )
                        {
                            inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                        } else {
                            inferred_ownership.insert(param.name.clone(), OwnershipMode::Borrowed);
                        }
                        str_ref_optimizable_params.remove(&param.name);
                        continue;
                    }
                    // Free-function AsRef runtime forwards (`strings::substring(line)`): keep
                    // owned WJ `string` so callers pass by value (CSV while-index gate).
                    if func.parent_type.is_none()
                        && self.param_only_forwarded_to_asref_str_runtime_modules(
                            &param.name,
                            body,
                            func,
                        )
                    {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                        str_ref_optimizable_params.remove(&param.name);
                        continue;
                    }
                    if matches!(
                        inferred_ownership.get(&param.name),
                        Some(OwnershipMode::Borrowed)
                    ) {
                        continue;
                    }
                    if let Some(passthrough_mode) = self.infer_passthrough_ownership(
                        &param.name,
                        &param.type_,
                        body,
                        registry,
                        &func.name,
                        func,
                    ) {
                        match passthrough_mode {
                            OwnershipMode::Owned => {
                                inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                            }
                            OwnershipMode::MutBorrowed => {
                                if inferred_ownership.get(&param.name)
                                    != Some(&OwnershipMode::Owned)
                                {
                                    inferred_ownership
                                        .insert(param.name.clone(), OwnershipMode::MutBorrowed);
                                }
                            }
                            OwnershipMode::Borrowed => {
                                if inferred_ownership.get(&param.name)
                                    != Some(&OwnershipMode::Owned)
                                {
                                    inferred_ownership
                                        .insert(param.name.clone(), OwnershipMode::Borrowed);
                                }
                            }
                        }
                        continue;
                    }
                    inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                }
            }
        }

        str_ref_optimizable_params.retain(|name| inferred_ownership.get(name) != Some(&OwnershipMode::Owned));

        // Signature-registry passthrough: readonly/mut-borrow callees win over stale Owned stubs.
        for param in &func.parameters {
            let live_body = Self::param_live_body(&param.name, &func.body);
            let body = &*live_body;
            if param.name == "self" {
                continue;
            }
            if Self::trait_param_is_owned_string(&param.type_) {
                if self.string_param_consumed_owned(&param.name, body, registry) {
                    inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                    str_ref_optimizable_params.remove(&param.name);
                    continue;
                }
                if self.param_needs_string_ref(&param.name, body, registry) {
                    if func.is_pub
                        && func.parent_type.is_none()
                        && self.param_used_bare_in_string_concat_expression(&param.name, body)
                    {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                    } else if inferred_ownership.get(&param.name) != Some(&OwnershipMode::Owned) {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Borrowed);
                    }
                    str_ref_optimizable_params.remove(&param.name);
                    continue;
                }
                if matches!(
                    self.infer_passthrough_ownership(
                        &param.name,
                        &param.type_,
                        body,
                        registry,
                        &func.name,
                        func,
                    ),
                    Some(OwnershipMode::Borrowed)
                ) {
                    // Do not demote free-function AsRef-only forwards to `&str` — callers
                    // must pass owned `String` (parse_vertex_line(line) after index clone).
                    if func.parent_type.is_none()
                        && self.param_only_forwarded_to_asref_str_runtime_modules(
                            &param.name,
                            body,
                            func,
                        )
                    {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                        str_ref_optimizable_params.remove(&param.name);
                    } else {
                        inferred_ownership.insert(param.name.clone(), OwnershipMode::Borrowed);
                        str_ref_optimizable_params.insert(param.name.clone());
                    }
                }
                continue;
            }
            if !self.is_copy_type(&param.type_)
                && !returned_parameters.contains(&param.name)
                && !self.is_stored_requiring_owned(&param.name, &param.type_, body, registry)
                && matches!(
                    self.infer_passthrough_ownership(
                        &param.name,
                        &param.type_,
                        body,
                        registry,
                        &func.name,
                        func,
                    ),
                    Some(OwnershipMode::MutBorrowed)
                )
            {
                // Mutating method calls (`items.sort`) must not demote mutated+returned
                // formals that reconcile already marked Owned.
                inferred_ownership.insert(param.name.clone(), OwnershipMode::MutBorrowed);
            }
        }

        self.settle_written_params(func, &mut inferred_ownership);
        let inferred_param_types: Vec<Type> = func
            .parameters
            .iter()
            .map(|param| {
                let is_string = matches!(param.type_, Type::String)
                    || matches!(param.type_, Type::Custom(ref name) if name == "string");
                if str_ref_optimizable_params.contains(&param.name) {
                    Type::Reference(Box::new(Type::Custom("str".to_string())))
                } else if is_string
                    && (param.pins_string_ref()
                        || self.param_needs_string_ref(&param.name, &Self::param_live_body(&param.name, &func.body), registry))
                {
                    Type::Reference(Box::new(Type::String))
                } else {
                    param.type_.clone()
                }
            })
            .collect();

        Ok(AnalyzedFunction {
            decl: func.clone(),
            inferred_ownership,
            inferred_param_types,
            mutated_variables,
            mutated_parameters,
            returned_parameters,
            field_extract_parameters,
            field_mutated_parameters,
            field_moved_parameters: self.field_moved_parameters(func),
            auto_clone_analysis,
            clone_optimizations,
            struct_mapping_optimizations,
            string_optimizations,
            assignment_optimizations,
            defer_drop_optimizations,
            const_static_optimizations,
            smallvec_optimizations,
            cow_optimizations,
            cache_locality,
            str_ref_optimizable_params,
            module_path: Vec::new(), module_const_types: self.module_const_types.clone(), type_aliases: self.type_aliases.clone(), imported_paths: self.imported_paths.clone(), param_traits: self.param_traits(func),
        })
    }

    /// Analyze a function that implements a trait method
    /// Use the trait's method signature instead of inferring
    pub(crate) fn analyze_trait_impl_function(
        &mut self,
        func: &FunctionDecl<'ast>,
        trait_name: &str,
        impl_block: &crate::parser::ast::ImplBlock<'ast>,
        program: &Program<'ast>,
        registry: &SignatureRegistry,
    ) -> Result<AnalyzedFunction<'ast>, String> {
        // Trait impl bodies may call `self.inherent_helper()` from `impl Type` — merge those decls.
        self.enter_impl_body(impl_block, program);
        let analyzed_base = self.analyze_function(func, registry);
        self.leave_impl_body();
        let mut analyzed = analyzed_base?;

        // Look up the trait definition
        // Try both the full trait name and just the last segment (e.g., "std::ops::Add" -> "Add")
        let trait_key = if let Some(pos) = trait_name.rfind("::") {
            &trait_name[pos + 2..]
        } else {
            trait_name
        };

        let is_std_operator_trait =
            crate::type_classification::is_consuming_operator_trait(trait_key);

        // For standard operator traits, use `self` (owned) instead of `&self`
        if is_std_operator_trait {
            // Standard operator trait (Add, Sub, Mul, etc.) - not defined in Windjammer stdlib
            // These traits use `self` (owned) for the first parameter (self), not `&self`
            // Example: `fn add(self, rhs: Rhs) -> Output`

            // For the first parameter (self), use Owned for Copy types
            if let Some(first_param) = func.parameters.first() {
                if first_param.name == "self" {
                    // Use Owned (self) for operator traits on Copy types
                    analyzed
                        .inferred_ownership
                        .insert("self".to_string(), OwnershipMode::Owned);
                }
            }
        } else if let Some(trait_decl) = self.trait_definitions.get(trait_key) {
            // Defer mutable trait registry updates until after this immutable borrow ends.
            let mut self_receiver_upgrades: Vec<(String, String, String, OwnershipMode)> =
                Vec::new();
            // Find the matching trait method
            if let Some(trait_method) = trait_decl.methods.iter().find(|m| m.name == func.name) {
                // Override ALL parameters to match trait signature
                // Trait implementations must match the trait's exact signature
                // Match by POSITION, not by name (trait uses "rhs", impl might use "other")
                for (i, trait_param) in trait_method.parameters.iter().enumerate() {
                    // Get the corresponding parameter from the implementation by position
                    if let Some(impl_param) = func.parameters.get(i) {
                        // WINDJAMMER PHILOSOPHY: Use ANALYZED trait method ownership, not AST ownership!
                        // The AST might have `self` (Owned) but analysis infers `&self` (Borrowed).
                        // Check if this trait method was analyzed (has default implementation)
                        let trait_methods_opt = self
                            .analyzed_trait_methods
                            .get(trait_key)
                            .or_else(|| self.analyzed_trait_methods.get(trait_name));
                        let trait_mode = if let Some(trait_methods) = trait_methods_opt {
                            if let Some(analyzed_trait_method) = trait_methods.get(&func.name) {
                                analyzed_trait_method
                                    .inferred_ownership
                                    .get(&trait_param.name)
                                    .copied()
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                        let impl_body_mode =
                            analyzed.inferred_ownership.get(&impl_param.name).copied();
                        let final_mode = if impl_param.name == "self" {
                            match (trait_mode, impl_body_mode) {
                                (Some(trait_m), Some(impl_m)) => {
                                    Self::merge_borrow_trait_receivers(trait_m, impl_m)
                                }
                                (Some(trait_m), None) => trait_m,
                                (None, Some(impl_m)) => impl_m,
                                (None, None) => self.convert_ownership_hint_to_mode(
                                    &trait_param.ownership,
                                    &trait_param.name,
                                ),
                            }
                        } else if let Some(mode) = trait_mode {
                            // E0053: `fn foo(self, key: string)` in the trait item is owned `String`
                            // in Rust — merged borrow hints from read-only impl bodies must not
                            // downgrade to `&str` when the trait declaration uses plain `string`.
                            // A Copy formal of a trait method is emitted by value (trait item and impl alike), so
                            // a borrow there would make call sites pass `&x` to a by-value formal.
                            if Self::trait_param_is_owned_string(&trait_param.type_)
                                || (mode == OwnershipMode::Borrowed && self.is_copy_type(&trait_param.type_))
                            {
                                OwnershipMode::Owned
                            } else {
                                mode
                            }
                        } else {
                            // E0053: Non-self trait impl params must match the trait declaration,
                            // not the impl body's borrow inference (e.g. read-only `string` → Owned).
                            self.convert_ownership_hint_to_mode(
                                &trait_param.ownership,
                                &trait_param.name,
                            )
                        };

                        if impl_param.name == "self" {
                            if let Some(trait_m) = trait_mode {
                                if final_mode != trait_m {
                                    self_receiver_upgrades.push((
                                        trait_name.to_string(),
                                        trait_key.to_string(),
                                        func.name.clone(),
                                        final_mode,
                                    ));
                                }
                            }
                        }

                        // INSERT or UPDATE with the final ownership mode
                        analyzed
                            .inferred_ownership
                            .insert(impl_param.name.clone(), final_mode);
                    }
                }
            }
            for (upgrade_trait_name, upgrade_trait_key, method_name, receiver) in
                self_receiver_upgrades
            {
                self.upgrade_trait_method_self_receiver(
                    &upgrade_trait_name,
                    &upgrade_trait_key,
                    &method_name,
                    receiver,
                );
            }
        } else if let Some(contract) =
            Self::declared_trait_method_contract(registry, trait_name, trait_key, &func.name)
        {
            // The trait is declared in another file of this crate or in a dependency, so this
            // file's analyzer has no `TraitDecl` for it. Its declared signature is still in the
            // registry (declaration stub or dependency metadata). Non-self formals follow that
            // contract by position, exactly as above: callers that resolve `Type::method` must
            // pass what the trait-shaped formal takes (owned `Graph`, not `&Graph`).
            if contract.param_ownership.len() == func.parameters.len() {
                // The receiver is position 0 of both lists; its mode is settled by the trait receiver join.
                let skip_receiver = usize::from(contract.has_self_receiver);
                for (impl_param, mode) in
                    func.parameters.iter().zip(contract.param_ownership.iter()).skip(skip_receiver)
                {
                    let mode = if *mode == OwnershipMode::Borrowed && self.is_copy_type(&impl_param.type_) {
                        OwnershipMode::Owned
                    } else {
                        *mode
                    };
                    analyzed.inferred_ownership.insert(impl_param.name.clone(), mode);
                }
            }
        }

        // E0053: Parameter types in generated Rust must match the trait declaration (impls may
        // rename parameters or use incompatible aliases). Ownership already matches the trait above.
        if !is_std_operator_trait {
            let analyzed_trait_fn = self
                .analyzed_trait_methods
                .get(trait_key)
                .and_then(|m| m.get(&func.name))
                .or_else(|| {
                    self.analyzed_trait_methods
                        .get(trait_name)
                        .and_then(|m| m.get(&func.name))
                });
            if let Some(trait_decl) = self.trait_definitions.get(trait_key) {
                if let Some(trait_method) = trait_decl.methods.iter().find(|m| m.name == func.name)
                {
                    for (i, trait_param) in trait_method.parameters.iter().enumerate() {
                        if i >= analyzed.inferred_param_types.len() {
                            break;
                        }
                        if Self::trait_param_is_owned_string(&trait_param.type_) {
                            if let Some(impl_param) = func.parameters.get(i) {
                                analyzed
                                    .inferred_ownership
                                    .insert(impl_param.name.clone(), OwnershipMode::Owned);
                                analyzed.str_ref_optimizable_params.remove(&impl_param.name);
                            }
                            analyzed.inferred_param_types[i] = trait_param.type_.clone();
                        } else if let Some(trait_ty) =
                            analyzed_trait_fn.and_then(|tf| tf.inferred_param_types.get(i))
                        {
                            analyzed.inferred_param_types[i] = trait_ty.clone();
                        }
                    }
                }
            } else if let Some(trait_fn) = analyzed_trait_fn {
                for (i, trait_ty) in trait_fn.inferred_param_types.iter().enumerate() {
                    if i < analyzed.inferred_param_types.len() {
                        analyzed.inferred_param_types[i] = trait_ty.clone();
                    }
                }
            }
        }

        Ok(analyzed)
    }

    /// Keep `inferred_ownership` aligned with formal codegen and registry metadata.
    fn reconcile_inferred_ownership_with_mutations(
        inferred_ownership: &mut HashMap<String, OwnershipMode>,
        func: &FunctionDecl<'_>,
        mutated_parameters: &HashSet<String>,
        returned_parameters: &HashSet<String>,
        field_mutated_parameters: &HashSet<String>,
    ) {
        for param in &func.parameters {
            if returned_parameters.contains(&param.name) {
                // Self receiver ownership is resolved by `infer_impl_self_receiver_ownership`;
                // field getters (`return self.field`) must not be upgraded to owned here.
                if param.name != "self" {
                    inferred_ownership.insert(param.name.clone(), OwnershipMode::Owned);
                }
                continue;
            }
            if mutated_parameters.contains(&param.name) {
                // Infer already chose Owned (move `self.scene` into a ctor
                // then write a remaining field). Do not demote back to MutBorrowed.
                if inferred_ownership.get(&param.name) == Some(&OwnershipMode::Owned) {
                    continue;
                }
                // Explicit `mut x: T` without field writes stays Owned (`mut x: T`):
                // Owned already satisfies `&mut self` method receivers.
                // Field mutation (or non-explicit mut) → MutBorrowed (`&mut T`).
                let owned_explicit_mut =
                    param.is_mutable && !field_mutated_parameters.contains(&param.name);
                inferred_ownership.insert(
                    param.name.clone(),
                    if owned_explicit_mut {
                        OwnershipMode::Owned
                    } else {
                        OwnershipMode::MutBorrowed
                    },
                );
            }
        }
    }

    /// The declared signature of `Trait::method` when the trait is declared outside this file: a
    /// key the registry recorded from a trait definition (declaration stub of a sibling module,
    /// or dependency metadata). `None` for anything that is not a trait-definition key.
    fn declared_trait_method_contract<'r>(
        registry: &'r SignatureRegistry,
        trait_name: &str,
        trait_key: &str,
        method: &str,
    ) -> Option<&'r FunctionSignature> {
        [trait_name, trait_key].iter().find_map(|t| {
            let key = format!("{t}::{method}");
            if registry.is_trait_method_key(&key) {
                registry.signature_declared_at(&key)
            } else {
                None
            }
        })
    }

    pub(crate) fn build_signature(
        &self,
        func: &AnalyzedFunction,
        registry: &SignatureRegistry,
    ) -> FunctionSignature {
        let param_ownership: Vec<OwnershipMode> = func
            .decl
            .parameters
            .iter()
            .map(|param| {
                // CRITICAL FIX: Check the actual type annotation FIRST
                // If parameter is explicitly declared as &T or &mut T, respect that
                use crate::parser::Type;
                match &param.type_ {
                    Type::Reference(_) => {
                        // Parameter is explicitly &T - must borrow
                        return OwnershipMode::Borrowed;
                    }
                    Type::MutableReference(_) => {
                        // Parameter is explicitly &mut T - must mut borrow
                        return OwnershipMode::MutBorrowed;
                    }
                    _ => {
                        // Not an explicit reference, use inference
                    }
                }

                if self.is_only_hashmap_lookup_key_param(&param.name, &func.decl.body, &func.decl) {
                    if self.is_copy_type(&param.type_) {
                        return OwnershipMode::Owned;
                    }
                    return OwnershipMode::Borrowed;
                }

                let inferred = func
                    .inferred_ownership
                    .get(&param.name)
                    .cloned()
                    .unwrap_or(OwnershipMode::Owned);

                // CRITICAL: Generic type parameters (like G in fn foo<G: Trait>(g: G))
                // should ALWAYS be Owned. The trait bound is on G, not on &G.
                // Adding & at call sites would break trait bounds.
                if Self::is_generic_type_param(&param.type_) {
                    return OwnershipMode::Owned;
                }

                // Copy types: usually owned, but respect MutBorrowed when the analyzer
                // determined the parameter is actually mutated. This ensures `fn increment(x: int)`
                // where `x = x + 1` generates `fn increment(x: &mut i64)` and the call site
                // auto-inserts `&mut`. Read-only Copy params stay Owned (pass by value).
                if self.is_copy_type(&param.type_) && inferred != OwnershipMode::MutBorrowed {
                    if param.is_mutable {
                        return OwnershipMode::Owned;
                    }
                    if func.mutated_parameters.contains(&param.name)
                        && !self.is_returned(&param.name, &func.decl.body)
                    {
                        return OwnershipMode::MutBorrowed;
                    }
                    if inferred == OwnershipMode::Borrowed
                        && !crate::type_classification::is_copy_pass_by_value_formal(&param.type_)
                        && self.param_only_used_as_field_enum_match_scrutinee(
                            &param.name,
                            &func.decl.body,
                        )
                    {
                        return OwnershipMode::Borrowed;
                    }
                    return OwnershipMode::Owned;
                }
                // THE WINDJAMMER WAY: The compiler infers ownership, not the user.
                // Non-Copy types follow the analyzer's inference:
                // - Borrowed: parameter is only read (default for read-only params)
                // - MutBorrowed: parameter is mutated
                // - Owned: parameter is consumed (returned, stored, iterated, etc.)
                inferred
            })
            .collect();

        // PHASE 2 STRING OPTIMIZATION: Use inferred parameter types when available
        // The analyzer determines which string parameters can be &str vs &String
        // based on how they're used in the function body.
        let mut param_types: Vec<Type> = func
            .decl
            .parameters
            .iter()
            .enumerate()
            .map(|(idx, param)| {
                func.inferred_param_types
                    .get(idx)
                    .cloned()
                    .unwrap_or_else(|| param.type_.clone())
            })
            .collect();
        let explicit_self = func
            .decl
            .parameters
            .first()
            .is_some_and(|p| p.name == "self" || p.name == "mut self");

        // Omitted `self` in source (`fn touch() { self... }`): analyzer stores ownership under
        // "self" but decl.parameters has no receiver. SignatureRegistry must still expose
        // `has_self_receiver` + `param_ownership[0]` so cross-type calls (e.g. `.touch()`) resolve.
        let synthetic_self_receiver =
            func.inferred_ownership.contains_key("self") && !explicit_self;

        let mut param_ownership = param_ownership;

        for (idx, param) in func.decl.parameters.iter().enumerate() {
            if func.returned_parameters.contains(&param.name) {
                if let Some(slot) = param_ownership.get_mut(idx) {
                    *slot = OwnershipMode::Owned;
                }
                continue;
            }
            if func.mutated_parameters.contains(&param.name) {
                let owned_explicit_mut =
                    param.is_mutable && !func.field_mutated_parameters.contains(&param.name);
                if let Some(slot) = param_ownership.get_mut(idx) {
                    *slot = if owned_explicit_mut {
                        OwnershipMode::Owned
                    } else {
                        OwnershipMode::MutBorrowed
                    };
                }
            }
        }

        if synthetic_self_receiver {
            let self_mode = func
                .inferred_ownership
                .get("self")
                .copied()
                .unwrap_or(OwnershipMode::Borrowed);
            param_ownership.insert(0, self_mode);
            let self_ty = func.decl.parent_type.as_ref().map(|n| Type::Custom(n.clone())).unwrap_or(Type::Custom("Self".to_string()));
            param_types.insert(0, self_ty);
        }

        let has_self_receiver = explicit_self || synthetic_self_receiver;

        // Phase 2: inferred_param_types may become `Reference`/`MutableReference` while
        // ownership inference still marks the parameter `Owned` (e.g. forwarding calls where
        // the body is only `Call(FieldAccess)` and ref analysis does not recurse).
        // Rust lowers these parameters as `&T` / `&mut T` — call-site helpers that key off
        // `param_ownership` must agree or we emit `.clone()` / `.to_string()` incorrectly.
        use crate::parser::Type as PType;
        // An implicit `self` occupies slot 0 of the signature but is not a declared parameter.
        let decl_offset = usize::from(synthetic_self_receiver);
        for idx in 0..param_types.len() {
            let ty = &param_types[idx];
            let Some(formal) = idx.checked_sub(decl_offset).and_then(|d| func.decl.parameters.get(d)).map(|p| &p.type_) else {
                continue;
            };
            // Copy scalars pass by value. Copy aggregates borrow only for field-enum-match
            // (`&T`) or mutation/passthrough (`&mut T`). Ref analysis may attach spurious
            // `Reference(T)` after field reads (e.g. `other.x`) — strip those to Owned.
            if self.is_copy_type(formal) {
                if crate::type_classification::is_copy_pass_by_value_formal(formal) {
                    if matches!(
                        param_types.get(idx),
                        Some(PType::Reference(_) | PType::MutableReference(_))
                    ) {
                        param_types[idx] = formal.clone();
                    }
                    if let Some(slot) = param_ownership.get_mut(idx).filter(|_| !func.decl.parameters.get(idx - decl_offset).is_some_and(|p| writes_through(func, p))) {
                        *slot = OwnershipMode::Owned;
                    }
                    continue;
                }
                if matches!(param_ownership.get(idx), Some(OwnershipMode::MutBorrowed)) {
                    param_types[idx] = PType::MutableReference(Box::new(formal.clone()));
                    continue;
                }
                if !self.param_only_used_as_field_enum_match_scrutinee(
                    &func.decl.parameters[idx - decl_offset].name,
                    &func.decl.body,
                ) {
                    if matches!(
                        param_types.get(idx),
                        Some(PType::Reference(_) | PType::MutableReference(_))
                    ) {
                        param_types[idx] = formal.clone();
                    }
                    if let Some(slot) = param_ownership.get_mut(idx) {
                        *slot = OwnershipMode::Owned;
                    }
                    continue;
                }
            }
            let mode = match ty {
                PType::Reference(_) => Some(OwnershipMode::Borrowed),
                PType::MutableReference(_) => Some(OwnershipMode::MutBorrowed),
                _ => None,
            };
            if let Some(mode) = mode {
                if let Some(slot) = param_ownership.get_mut(idx) {
                    *slot = mode;
                }
            }
        }

        // Emit `Reference(T)` in converged signatures when ownership is borrowed but the
        // AST type is bare `T` — call-site IR + should_borrow key off param_types.
        for (idx, own) in param_ownership.iter().enumerate() {
            let Some(formal) = idx.checked_sub(decl_offset).and_then(|d| func.decl.parameters.get(d)).map(|p| &p.type_) else {
                continue;
            };
            if Self::is_generic_type_param(formal) {
                continue;
            }
            if self.is_copy_type(formal) {
                if crate::type_classification::is_copy_pass_by_value_formal(formal) {
                    continue;
                }
                match own {
                    OwnershipMode::MutBorrowed => {}
                    OwnershipMode::Borrowed
                        if self.param_only_used_as_field_enum_match_scrutinee(
                            &func.decl.parameters[idx - decl_offset].name,
                            &func.decl.body,
                        ) => {}
                    _ => continue,
                }
            }
            if Self::is_windjammer_text_param_type(formal) {
                continue;
            }
            if matches!(formal, PType::Reference(_) | PType::MutableReference(_)) {
                continue;
            }
            match own {
                OwnershipMode::Borrowed
                    if !matches!(param_types.get(idx), Some(PType::Reference(_))) =>
                {
                    param_types[idx] = PType::Reference(Box::new(formal.clone()));
                }
                OwnershipMode::MutBorrowed
                    if !matches!(param_types.get(idx), Some(PType::MutableReference(_))) =>
                {
                    param_types[idx] = PType::MutableReference(Box::new(formal.clone()));
                }
                _ => {}
            }
        }

        // Formal types: AST annotations before body-inferred Reference wrap (call-site vs formal).
        let mut formal_param_types: Vec<PType> = func
            .decl
            .parameters
            .iter()
            .map(|p| p.type_.clone())
            .collect();
        if synthetic_self_receiver {
            let self_ty = func
                .decl
                .parent_type
                .as_ref()
                .map(|n| PType::Custom(n.clone()))
                .unwrap_or(PType::Custom("Self".to_string()));
            formal_param_types.insert(0, self_ty);
        }

        // Module-level plain `string` formals stay owned `String` when not str_ref-optimized.
        if func.decl.parent_type.is_none() {
            let str_ref_optimized = if !func.decl.is_extern {
                self.analyze_str_ref_optimizable_params(&func.decl, registry)
            } else {
                std::collections::HashSet::new()
            };
            for (idx, param) in func.decl.parameters.iter().enumerate().filter(|(_, p)| Self::is_windjammer_text_param_type(&p.type_) && !writes_through(func, p)) {
                if self.module_string_in_mutual_recursion_owned_contract(
                    &param.name,
                    &func.decl,
                    registry,
                ) {
                    if idx < formal_param_types.len() {
                        formal_param_types[idx] = param.type_.clone();
                    }
                    if idx < param_ownership.len() {
                        param_ownership[idx] = OwnershipMode::Owned;
                    }
                    if idx < param_types.len() {
                        param_types[idx] = param.type_.clone();
                    }
                    continue;
                }
                if Self::trait_param_is_owned_string(&param.type_)
                    && !str_ref_optimized.contains(&param.name)
                {
                    if self.string_param_consumed_owned(&param.name, &func.decl.body, registry) {
                        if idx < param_ownership.len() {
                            param_ownership[idx] = OwnershipMode::Owned;
                        }
                        if idx < param_types.len() {
                            param_types[idx] = param.type_.clone();
                        }
                        continue;
                    }
                    if self.param_needs_string_ref(&param.name, &func.decl.body, registry) {
                        // Pub module APIs keep owned `String` for concat/builder APIs
                        // (`a + &b`) while read-only helpers still demote (`parse_body`).
                        if func.decl.parent_type.is_none()
                            && func.decl.is_pub
                            && self.param_used_bare_in_string_concat_expression(
                                &param.name,
                                &func.decl.body,
                            )
                        {
                            if idx < param_ownership.len() {
                                param_ownership[idx] = OwnershipMode::Owned;
                            }
                            if idx < param_types.len() {
                                param_types[idx] = param.type_.clone();
                            }
                        } else {
                            if idx < param_ownership.len() {
                                param_ownership[idx] = OwnershipMode::Borrowed;
                            }
                            if idx < param_types.len() {
                                param_types[idx] = PType::Reference(Box::new(PType::String));
                            }
                        }
                        continue;
                    }
                    if param_ownership.get(idx).is_some_and(|o| {
                        matches!(o, OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
                    }) {
                        continue;
                    }
                    if idx < formal_param_types.len() {
                        formal_param_types[idx] = param.type_.clone();
                    }
                    if idx < param_ownership.len() {
                        param_ownership[idx] = OwnershipMode::Owned;
                    }
                    if idx < param_types.len() {
                        param_types[idx] = param.type_.clone();
                    }
                } else if Self::trait_param_is_owned_string(&param.type_)
                    && str_ref_optimized.contains(&param.name)
                {
                    // Phase-2 `&str` optimization already decided this formal is only
                    // borrowed (`println!("{}", s)`). Leaving the inferred Owned slot
                    // made call sites emit `name.to_string()` into a String formal.
                    if idx < param_ownership.len() {
                        param_ownership[idx] = OwnershipMode::Borrowed;
                    }
                }
            }
        }

        // Extern FFI string parameters are converted at the call site (string_to_ffi).
        // Registry ownership for passthrough must stay Borrowed so Windjammer wrappers
        // keep &str APIs and callers auto-borrow; codegen adds .to_string() at the boundary.
        if func.decl.is_extern {
            for (idx, ty) in formal_param_types.iter().enumerate() {
                if has_self_receiver && idx == 0 {
                    continue;
                }
                if Self::is_windjammer_text_param_type(ty) {
                    if let Some(slot) = param_ownership.get_mut(idx) {
                        *slot = OwnershipMode::Borrowed;
                    }
                }
            }
        }

        // Phase 3: Mirror impl-method registration — when ownership is Borrowed/MutBorrowed
        // but param_types still use bare `T`, wrap as `Reference(T)` / `MutableReference(T)`
        // so call-site lowering agrees with formal parameter codegen. Stale engine metadata
        // that marks owned `Custom(T)` as Borrowed keeps bare `T` and is handled separately.
        // Only `param_types` is wrapped — `formal_param_types` stays bare AST types.
        //
        // For borrowed string params, use str_ref optimization to determine &str vs &String:
        // - Params that are str_ref-optimizable → &str (performance)
        // - Params that need &String (e.g., passed to Vec::contains) → &String (correctness)
        let str_ref_optimized = if !func.decl.is_extern {
            self.analyze_str_ref_optimizable_params(&func.decl, registry)
        } else {
            std::collections::HashSet::new()
        };
        // Extern FFI non-text parameters are owned at the C boundary (`Vec<u8>`, structs, etc.).
        // Empty extern declarations have no body — inference may mark them Borrowed and wrap
        // param_types in Reference(T), which breaks call-site move/clone (regression-043).
        if func.decl.is_extern {
            for (idx, ty) in formal_param_types.iter().enumerate() {
                if has_self_receiver && idx == 0 {
                    continue;
                }
                if Self::is_windjammer_text_param_type(ty) {
                    continue;
                }
                if let Some(slot) = param_ownership.get_mut(idx) {
                    *slot = OwnershipMode::Owned;
                }
                if let Some(slot) = param_types.get_mut(idx) {
                    let unwrapped = match slot.clone() {
                        PType::Reference(inner) | PType::MutableReference(inner) => Some(*inner),
                        _ => None,
                    };
                    if let Some(owned) = unwrapped {
                        *slot = owned;
                    }
                }
            }
        }

        for (idx, param) in func.decl.parameters.iter().enumerate() {
            if has_self_receiver && idx == 0 && param.name == "self" {
                continue;
            }
            if !self.is_copy_type(&param.type_)
                && self.is_stored_requiring_owned(
                    &param.name,
                    &param.type_,
                    &func.decl.body,
                    registry,
                )
            {
                if let Some(slot) = param_ownership.get_mut(idx) {
                    *slot = OwnershipMode::Owned;
                }
                if let Some(ty) = param_types.get_mut(idx) {
                    *ty = param.type_.clone();
                }
            }
        }

        for (idx, ownership) in param_ownership.iter().enumerate() {
            if func.decl.is_extern {
                continue;
            }
            if has_self_receiver && idx == 0 {
                continue;
            }
            let Some(ty) = param_types.get_mut(idx) else {
                continue;
            };
            match ownership {
                OwnershipMode::Borrowed
                    if !matches!(ty, PType::Reference(_) | PType::MutableReference(_))
                        && !self.is_copy_type(ty)
                        && !(func.decl.parent_type.is_none()
                            && matches!(ownership, OwnershipMode::Owned)
                            && func
                                .decl
                                .parameters
                                .get(idx)
                                .is_some_and(|p| Self::trait_param_is_owned_string(&p.type_))) =>
                {
                    *ty = if Self::is_windjammer_text_param_type(ty) {
                        let adj_idx = if has_self_receiver { idx - 1 } else { idx };
                        let param_name = func.decl.parameters.get(adj_idx).map(|p| p.name.as_str());
                        if param_name.is_some_and(|n| str_ref_optimized.contains(n)) {
                            PType::Reference(Box::new(PType::Custom("str".into())))
                        } else {
                            PType::Reference(Box::new(PType::String))
                        }
                    } else {
                        PType::Reference(Box::new(ty.clone()))
                    };
                }
                OwnershipMode::MutBorrowed if !matches!(ty, PType::MutableReference(_)) => {
                    *ty = PType::MutableReference(Box::new(ty.clone()));
                }
                _ => {}
            }
        }

        // Extract return type for smart string inference
        let return_type = func.decl.return_type.clone();

        let field_extract_params = Some(
            func.decl
                .parameters
                .iter()
                .map(|p| func.field_extract_parameters.contains(&p.name))
                .collect(),
        );
        FunctionSignature {
            name: func.decl.name.clone(),
            param_types,
            formal_param_types,
            param_ownership,
            return_type,
            return_ownership: OwnershipMode::Owned, // For now, always owned
            has_self_receiver,
            is_extern: func.decl.is_extern,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params,
            forwarding_borrow_params: None,
        }
    }

    /// Register all analyzed trait methods into a signature registry under
    /// `TraitName::method_name` keys.
    pub fn register_trait_methods_in_registry(
        &self,
        trait_methods: &std::collections::HashMap<
            String,
            std::collections::HashMap<String, AnalyzedFunction<'_>>,
        >,
        registry: &mut super::SignatureRegistry,
    ) {
        for (trait_name, methods) in trait_methods {
            for (method_name, analyzed_func) in methods {
                let sig = self.build_signature(analyzed_func, registry);
                let qualified_name = format!("{}::{}", trait_name, method_name);
                registry.record_trait_method_key(qualified_name.clone());
                registry.add_function(qualified_name, sig);
            }
        }
    }
}
