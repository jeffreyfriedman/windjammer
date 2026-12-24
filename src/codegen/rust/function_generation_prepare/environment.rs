//! Entry point: set up the per-function analyzer state before a regular function is emitted.

use crate::analyzer::*;
use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Push `#[test]` for `test_*` functions in `*_test.wj` files when no `@test` / `@property_test`.
    pub(in crate::codegen::rust) fn push_auto_test_attribute_if_needed(
        &self,
        func: &FunctionDecl<'ast>,
        output: &mut String,
    ) {
        let filename_str = self.current_wj_file.to_string_lossy();
        let is_test_file = filename_str.ends_with("_test.wj") || filename_str.contains("_test.wj");
        let is_test_function = func.name.starts_with("test_");
        let has_test_decorator = func.decorators.iter().any(|d| d.is(DecoratorKind::Test));
        let has_property_test = func.decorators.iter().any(|d| d.is(DecoratorKind::PropertyTest));

        if is_test_file && is_test_function && !has_test_decorator && !has_property_test {
            output.push_str("#[test]\n");
        }
    }


    /// Configure `CodeGenerator` fields from `AnalyzedFunction` before signature/body emission.
    pub(in crate::codegen::rust) fn prepare_codegen_environment_for_regular_function(
        &mut self,
        analyzed: &AnalyzedFunction<'ast>,
    ) {
        let func = &analyzed.decl;

        // LOCAL VARIABLE TRACKING: Push new scope for this function
        self.local_variable_scopes
            .push(std::collections::HashSet::new());

        self.borrow_delegation_formal_cache.borrow_mut().clear();
        self.borrow_delegation_formal_in_progress
            .borrow_mut()
            .clear();

        // AUTO-CLONE: Load auto-clone analysis for this function.
        // When IR cutover is active for clones, read from IrFunction's optimization hints.
        if self.ir_cutover.clones && self.current_ir_function.is_some() {
            if let Some(ir_fn) = &self.current_ir_function {
                self.auto_clone_analysis = Some(self.without_module_item_clones(ir_fn.optimizations.auto_clone.clone()));
            }
        } else {
            self.auto_clone_analysis = Some(self.without_module_item_clones(analyzed.auto_clone_analysis.clone()));
        }
        self.auto_clone_counter = 0;
        self.load_clone_facts(func);
        self.current_function_params = func.parameters.clone();
        self.current_function_is_async = func.is_async || func.decorators.iter().any(|d| d.is(DecoratorKind::Async));
        self.current_field_moved_params = analyzed.field_moved_parameters.clone();
        self.current_function_name = Some(func.name.to_string());
        self.current_function_type_bounds = crate::codegen::rust::function_generation_signature::type_bounds(func);

        // Clear local variable types for new function scope
        self.local_var_types.clear();
        self.local_closure_sigs.clear();
        self.explicit_ref_let_bindings.clear();
        self.borrowed_iterator_vars.clear();

        // Track function return type for string literal conversion
        self.set_return_type_and_list_positions(func);
        // Propagate collection return type to `.collect()` turbofish when RHS lacks annotation.
        // Never use String/Option/etc. — those are not collect targets.
        self.collect_target_type = func
            .return_type
            .as_ref()
            .filter(|t| {
                crate::codegen::rust::collection_detection::type_is_collect_turbofish_target(t)
            })
            .cloned();

        // Track method return types for usize inference in comparisons
        // When in an impl block, record the return type so expression_produces_usize
        // can resolve method calls like animation.frame_count() → usize
        if self.in_impl_block {
            if let Some(ref ret_type) = func.return_type {
                self.method_return_types
                    .insert(func.name.to_string(), ret_type.clone());
            }

            // NEW ARCHITECTURE: Register method signature for type-based parameter resolution
            // This replaces ALL hard-coded method name heuristics
            if let Some(impl_type) = self.current_struct_name.clone() {
                self.register_impl_method_signature_from_analyzed(&impl_type, func, analyzed);
            }
        }

        // Track function body for data flow analysis
        self.current_function_body = func.body.clone();
        self.full_function_body_snapshot = func.body.clone();

        // FOR-LOOP AUTO-BORROW: Pre-scan function body to find local variables
        // that are iterated in for-loops and also used after the loop.
        // These need `&` auto-inserted to prevent consuming the collection.
        self.precompute_for_loop_borrows(&func.body);

        // Track parameters inferred as borrowed/mut-borrowed for codegen decisions.
        // Uses IR-backed helpers when cutover is enabled, falling back to AnalyzedFunction.
        self.inferred_borrowed_params.clear();
        self.inferred_mut_borrowed_params.clear();
        self.current_fn_emitted_mut_arg_indices.clear();
        self.str_ref_optimized_params.clear();
        self.into_string_formal_params.clear();
        self.collection_key_owned_params.clear();
        self.emitted_rust_ref_formals.clear();
        self.compute_mixed_forwarder_params(func);
        self.current_func_is_pure_forwarding_delegate = self.func_is_pure_forwarding_delegate(func);
        for (param_name, ownership) in self.get_all_param_ownership(analyzed) {
            if param_name != "self" {
                if let Some(param) = func.parameters.iter().find(|p| p.name == param_name) {
                    // Single-arg forwards into owned non-copy callees on `self` / `self.field`
                    // (`DataTable::column` → `Table::column(col)`) must not inherit stale Borrowed.
                    if self.param_single_arg_owned_self_or_field_forward(param, func) {
                        continue;
                    }
                }
                if func.parameters.iter().any(|p| {
                    p.name == param_name
                        && self
                            .current_struct_name
                            .as_ref()
                            .is_some_and(|sn| self.struct_is_owned_engine_key_facade(sn, p))
                }) {
                    continue;
                }
                if self.param_passed_to_owned_self_method_arg(
                    func.body.as_slice(),
                    &param_name,
                    func,
                ) {
                    continue;
                }
                if self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param_name,
                    func,
                ) {
                    continue;
                }
                if self.param_only_used_in_discarding_let_binding(
                    func.body.as_slice(),
                    &param_name,
                    func,
                ) {
                    continue;
                }
            }
            match ownership {
                crate::analyzer::OwnershipMode::Borrowed => {
                    self.inferred_borrowed_params.insert(param_name);
                }
                crate::analyzer::OwnershipMode::MutBorrowed => {
                    // Mutated+returned formals stay Owned (solver lattice).
                    if analyzed.returned_parameters.contains(&param_name) {
                        self.inferred_mut_borrowed_params.remove(&param_name);
                    } else if self.param_passes_to_wj_owned_sibling_call(
                        func.body.as_slice(),
                        &param_name,
                        func,
                    ) || self.param_only_forwards_to_emitted_owned_callees(
                        func.body.as_slice(),
                        &param_name,
                        func,
                    ) {
                        // Stale solver MutBorrowed on map-homonym methods must not
                        // demote owned forwards (`has_key` → `get`, store patch paths).
                        self.inferred_mut_borrowed_params.remove(&param_name);
                    } else {
                        self.inferred_mut_borrowed_params.insert(param_name);
                    }
                }
                _ => {}
            }
        }
        // Legacy analyzer path only — IR solver is authoritative when ownership cutover is on.
        if !self.ir_cutover.ownership {
            for (param_name, ownership) in &analyzed.inferred_ownership {
                if param_name != "self" {
                    if self.param_passes_to_wj_owned_sibling_call(
                        func.body.as_slice(),
                        param_name,
                        func,
                    ) {
                        continue;
                    }
                    if self.param_only_used_in_discarding_let_binding(
                        func.body.as_slice(),
                        param_name,
                        func,
                    ) {
                        continue;
                    }
                }
                match ownership {
                    crate::analyzer::OwnershipMode::Borrowed => {
                        self.inferred_borrowed_params.insert(param_name.clone());
                    }
                    crate::analyzer::OwnershipMode::MutBorrowed => {
                        self.inferred_mut_borrowed_params.insert(param_name.clone());
                    }
                    _ => {}
                }
            }
        }

        // Copy aggregates borrow only when converged signature carries Reference(T)
        // (field-enum-match readonly pattern). Stale Borrowed metadata alone must not
        // emit `&Vec3` formals (bug_copy_vec3_formal_param_not_ref).
        for (idx, param) in func.parameters.iter().enumerate() {
            if param.name == "self" {
                continue;
            }
            if !self.is_type_copy(&param.type_) {
                continue;
            }
            if crate::type_classification::is_copy_pass_by_value_formal(&param.type_) {
                continue;
            }
            let converged_borrow = self
                .get_signature_with_global(&func.name)
                .and_then(|sig| sig.param_ownership.get(idx))
                .is_some_and(|o| {
                    matches!(
                        o,
                        crate::analyzer::OwnershipMode::Borrowed
                            | crate::analyzer::OwnershipMode::MutBorrowed
                    )
                });
            if !converged_borrow {
                let analyzer_borrowed =
                    analyzed
                        .inferred_ownership
                        .get(&param.name)
                        .is_some_and(|m| {
                            matches!(
                                m,
                                crate::analyzer::OwnershipMode::Borrowed
                                    | crate::analyzer::OwnershipMode::MutBorrowed
                            )
                        });
                if !analyzer_borrowed {
                    self.inferred_borrowed_params.remove(&param.name);
                    self.inferred_mut_borrowed_params.remove(&param.name);
                }
            }
        }

        // Registry converged Owned overrides stale borrow hints (Copy Vec3 field reads).
        // Declaration-stub Owned → body-converged Borrowed is a refinement for non-text
        // types (readonly `Vec<f32>`, readonly `Key` projection) — do not strip.
        for (idx, param) in func.parameters.iter().enumerate() {
            if param.name == "self" {
                continue;
            }
            if self
                .get_signature_with_global(&func.name)
                .and_then(|sig| sig.param_ownership.get(idx))
                == Some(&crate::analyzer::OwnershipMode::Owned)
            {
                if analyzed.inferred_ownership.get(&param.name)
                    == Some(&crate::analyzer::OwnershipMode::Borrowed)
                    && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                {
                    continue;
                }
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
            }
        }

        // Track Phase 2 string-optimized parameters (string type params that become &str).
        // Uses IR-backed str_ref check when cutover is enabled.
        for param in &func.parameters {
            if param.pins_string_ref() {
                self.str_ref_optimized_params.remove(&param.name);
            }
        }
        if self.ir_cutover.str_ref && self.current_ir_function.is_some() {
            if let Some(ir_fn) = &self.current_ir_function {
                for param_name in &ir_fn.str_ref_params {
                    if analyzed.inferred_ownership.get(param_name)
                        == Some(&crate::analyzer::OwnershipMode::Owned)
                    {
                        continue;
                    }
                    self.str_ref_optimized_params.insert(param_name.clone());
                }
            }
            for param_name in &analyzed.str_ref_optimizable_params {
                if self.str_ref_optimized_params.contains(param_name)
                    || !self.str_ref_optimizable_param(analyzed, param_name)
                {
                    continue;
                }
                if analyzed.inferred_ownership.get(param_name)
                    == Some(&crate::analyzer::OwnershipMode::Owned)
                {
                    continue;
                }
                // Read-only HashMap key helpers prefer &str (get(key), not get(&key)).
                self.str_ref_optimized_params.insert(param_name.clone());
            }
        } else {
            for param_name in &analyzed.str_ref_optimizable_params {
                if !self.str_ref_optimizable_param(analyzed, param_name) {
                    continue;
                }
                if analyzed.inferred_ownership.get(param_name)
                    == Some(&crate::analyzer::OwnershipMode::Owned)
                {
                    continue;
                }
                // Read-only map-key formals use &str; call sites pass the key without
                // an extra `&` (avoids &&str when the formal is already borrowed).
                self.str_ref_optimized_params.insert(param_name.clone());
            }
        }

        if self.ir_cutover.ownership {
            for param in &func.parameters {
                if param.name == "self" {
                    continue;
                }
                if self
                    .current_struct_name
                    .as_ref()
                    .is_some_and(|sn| self.struct_is_owned_engine_key_facade(sn, param))
                {
                    self.inferred_borrowed_params.remove(&param.name);
                    self.inferred_mut_borrowed_params.remove(&param.name);
                    continue;
                }
                if self.current_fn_mixed_forwarder_params.contains(&param.name)
                    || self.param_has_forward_ref_keep_owned(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                {
                    self.inferred_borrowed_params.remove(&param.name);
                    self.str_ref_optimized_params.remove(&param.name);
                    continue;
                }
                if self.param_stored_in_owned_payload(func.body.as_slice(), &param.name) {
                    self.inferred_borrowed_params.remove(&param.name);
                    self.inferred_mut_borrowed_params.remove(&param.name);
                    self.str_ref_optimized_params.remove(&param.name);
                    continue;
                }
                if self.param_only_used_in_discarding_let_binding(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) {
                    continue;
                }
                match self
                    .param_ownership_for_formal_demotion(&param.name, analyzed)
                    .or_else(|| analyzed.inferred_ownership.get(&param.name).copied())
                {
                    Some(crate::analyzer::OwnershipMode::Borrowed) => {
                        if self.param_only_used_as_call_argument(
                            func.body.as_slice(),
                            &param.name,
                            func,
                        ) && !self
                            .param_should_emit_borrowed_delegation_formal(param, func)
                            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                            && !self.is_type_copy(&param.type_)
                        {
                            // has_key → get: body-converged borrow must not emit `&Key`
                            // when the callee chain keeps WJ-owned formals.
                        } else {
                            self.inferred_borrowed_params.insert(param.name.clone());
                        }
                    }
                    Some(crate::analyzer::OwnershipMode::MutBorrowed) => {
                        // Body-converged MutBorrowed must not demote forwarders to `&mut T`
                        // when the callee emits owned `mut deps: AppDeps` (dogfood).
                        if !self.param_passes_to_wj_owned_sibling_call(
                            func.body.as_slice(),
                            &param.name,
                            func,
                        ) && !self.param_only_forwards_to_emitted_owned_callees(
                            func.body.as_slice(),
                            &param.name,
                            func,
                        ) && !crate::compiler::multipass_bare_pass_demotion::param_forwards_fields_in_call_args_only(
                            func.body.as_slice(),
                            &param.name,
                        ) {
                            self.inferred_mut_borrowed_params.insert(param.name.clone());
                        }
                    }
                    _ => {}
                }
            }
        } else {
            for (idx, param) in func.parameters.iter().enumerate() {
                if param.name != "self"
                    && self.param_passes_to_wj_owned_sibling_call(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                {
                    continue;
                }
                if self.collection_key_owned_params.contains(&param.name) {
                    continue;
                }
                if self.param_only_used_in_discarding_let_binding(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) {
                    continue;
                }
                if let Some(Type::Reference(inner)) = analyzed.inferred_param_types.get(idx) {
                    if matches!(
                        &**inner,
                        Type::Custom(s) if s == "str" || s == "string" || s == "String"
                    ) || matches!(&**inner, Type::String)
                    {
                        self.str_ref_optimized_params.insert(param.name.clone());
                    }
                    self.inferred_borrowed_params.insert(param.name.clone());
                } else if let Some(Type::MutableReference(_)) =
                    analyzed.inferred_param_types.get(idx)
                {
                    self.inferred_mut_borrowed_params.insert(param.name.clone());
                }
            }
        }

        // Track explicit &String/&string params that become &str via type_to_rust
        // (Type::Reference(String) → "&str"). These aren't Phase 2 optimized but still
        // need .to_string() conversions in the body (e.g., Some(s) → Some(s.to_string())).
        for param in &func.parameters {
            if matches!(&param.type_, Type::Reference(inner)
                if matches!(&**inner, Type::String)
                    || matches!(&**inner, Type::Custom(ref n) if n == "string" || n == "String"))
            {
                self.str_ref_optimized_params.insert(param.name.clone());
            }
        }

        // METHOD PARAM OWNERSHIP: Register this method's parameter ownership modes
        // for use at call sites (auto-borrow arguments).
        {
            let ownership_vec: Vec<(String, crate::analyzer::OwnershipMode)> = func
                .parameters
                .iter()
                .filter(|p| p.name != "self")
                .map(|param| {
                    let mode = if self.current_fn_mixed_forwarder_params.contains(&param.name)
                        || self.param_has_forward_ref_keep_owned(
                            func.body.as_slice(),
                            &param.name,
                            func,
                        ) {
                        crate::analyzer::OwnershipMode::Owned
                    } else if self.inferred_mut_borrowed_params.contains(&param.name) {
                        crate::analyzer::OwnershipMode::MutBorrowed
                    } else if self.inferred_borrowed_params.contains(&param.name)
                        || self.str_ref_optimized_params.contains(&param.name)
                    {
                        crate::analyzer::OwnershipMode::Borrowed
                    } else {
                        self.get_param_ownership(&param.name, analyzed)
                            .unwrap_or(crate::analyzer::OwnershipMode::Owned)
                    };
                    (param.name.clone(), mode)
                })
                .collect();
            if !ownership_vec.is_empty() {
                self.method_param_ownership
                    .insert(func.name.to_string(), ownership_vec);
            }
        }

        // WINDJAMMER FIX: Track usize-typed parameters for auto-cast logic
        // DON'T clear here - we need to accumulate variables from let statements during generation!
        // Only clear at the very beginning of function generation, before body processing.
        // TDD FIX (Bug #3): Moved clear to happen BEFORE pre-passes, so marking during
        // statement generation can accumulate variables.

        // Clear ONCE at function start (before any analysis)
        self.usize_variables.clear();
        self.codegen_i32_binding_names.clear();
        self.literal_init_wj_int_loop_counters.clear();
        self.explicit_wj_int_annotated_locals.clear();

        // When a parameter is declared as `usize`, add it to usize_variables
        // so expression_produces_usize() correctly identifies it
        for (param_idx, param) in func.parameters.iter().enumerate() {
            // Use inferred type if available, otherwise use declared type
            let param_type = analyzed
                .inferred_param_types
                .get(param_idx)
                .unwrap_or(&param.type_);

            // Check if this parameter is usize
            if matches!(param_type, Type::Custom(name) if name == "usize") {
                self.usize_variables.insert(param.name.clone());
            }
        }

        // PHASE 8 OPTIMIZATION: Load SmallVec optimizations for this function
        // DISABLED: SmallVec optimizations conflict with return types
        // TODO: Re-enable with smarter conversion at return sites
        self.smallvec_optimizations.clear();
        // for opt in &analyzed.smallvec_optimizations {
        // self.smallvec_optimizations
        // .insert(opt.variable.clone(), opt.clone());
        // self.needs_smallvec_import = true; // Mark that we need the smallvec crate
        // }

        // PHASE 9 OPTIMIZATION: Load Cow optimizations for this function
        self.cow_optimizations.clear();
        for opt in &analyzed.cow_optimizations {
            self.cow_optimizations.insert(opt.variable.clone());
            self.needs_cow_import = true; // Mark that we need Cow from std::borrow
        }

        // PHASE 3 OPTIMIZATION: Load struct mapping optimizations
        // Track which structs can use optimized construction strategies
        self.struct_mapping_hints.clear();
        for opt in &analyzed.struct_mapping_optimizations {
            self.struct_mapping_hints
                .insert(opt.target_struct.clone(), opt.strategy.clone());
        }

        // PHASE 4 OPTIMIZATION: Load string operation optimizations
        // Track capacity hints for string operations
        self.string_capacity_hints.clear();

        // PHASE 5 OPTIMIZATION: Load assignment operation optimizations
        // Track which variables can use compound assignment operators
        self.assignment_optimizations.clear();
        for opt in &analyzed.assignment_optimizations {
            self.assignment_optimizations
                .insert(opt.variable.clone(), opt.operation.clone());
        }
        for opt in &analyzed.string_optimizations {
            if let Some(capacity) = opt.estimated_capacity {
                self.string_capacity_hints.insert(opt.location, capacity);
            }
        }

        // PHASE 6 OPTIMIZATION: Load defer drop optimizations
        // Track variables that should have their drops deferred to background thread
        self.defer_drop_optimizations = analyzed.defer_drop_optimizations.clone();

        self.promote_params_used_in_loop_bodies_to_borrowed(func);
        self.promote_callee_forwarded_borrows(func);
        self.preserve_owned_formals_for_tryop_forwards(func);
        self.promote_callee_forwarded_mut_borrows(func);
        self.promote_readonly_operand_borrows(func, analyzed);
        self.strip_borrow_inference_for_owning_param_uses(func);
        self.strip_borrow_inference_for_explicit_clone_demoted_callees(func);
        if self.in_impl_block
            && self.current_struct_name.is_some() {
                self.sync_method_registry_from_inferred_borrows(func, analyzed);
                self.promote_unused_readonly_vec_params_to_borrowed(func);
            }
        self.preserve_owned_formals_for_collection_key_only_params(func);

        // Analyzer converged Borrowed beats stale IR Owned for readonly passthrough wrappers.
        if self.ir_cutover.ownership {
            for (param_name, ownership) in &analyzed.inferred_ownership {
                if param_name == "self" {
                    continue;
                }
                // Copy aggregates (`through: Lsn`) pass by value — stale IR Borrowed from
                // readonly field reads must not demote caller params to `&through` (regression-060).
                if func.parameters.iter().any(|p| {
                    p.name == *param_name
                        && self.is_type_copy(&p.type_)
                        && !crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
                }) {
                    continue;
                }
                if !matches!(ownership, crate::analyzer::OwnershipMode::Borrowed) {
                    continue;
                }
                if let Some(param) = func.parameters.iter().find(|p| p.name == *param_name) {
                    if self.param_is_single_arg_call_only_delegate(param, func)
                        && self.param_passed_to_owned_non_copy_method_arg(
                            func.body.as_slice(),
                            param_name,
                            func,
                        )
                    {
                        continue;
                    }
                }
                if self.collection_key_owned_params.contains(param_name) {
                    continue;
                }
                if self.current_fn_mixed_forwarder_params.contains(param_name)
                    || self.param_passes_to_wj_owned_sibling_call(
                        func.body.as_slice(),
                        param_name,
                        func,
                    )
                {
                    continue;
                }
                if self.current_struct_name.as_ref().is_some_and(|sn| {
                    func.parameters.iter().any(|p| {
                        p.name == *param_name && self.struct_is_owned_engine_key_facade(sn, p)
                    })
                }) {
                    continue;
                }
                if self.param_passed_via_tryop_to_borrowing_callee(
                    func.body.as_slice(),
                    param_name,
                    func,
                ) {
                    continue;
                }
                self.inferred_borrowed_params.insert(param_name.clone());
                self.inferred_mut_borrowed_params.remove(param_name);
            }
            for (param_name, ownership) in &analyzed.inferred_ownership {
                if param_name == "self" {
                    continue;
                }
                if !matches!(ownership, crate::analyzer::OwnershipMode::MutBorrowed) {
                    continue;
                }
                if self.param_rebound_as_mutable_local(func.body.as_slice(), param_name) {
                    continue;
                }
                if func.parameters.iter().any(|p| {
                    p.name == *param_name
                        && crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
                        && !analyzed.mutated_parameters.contains(param_name)
                        && !analyzed.field_mutated_parameters.contains(param_name)
                }) {
                    continue;
                }
                if func.parameters.iter().any(|p| {
                    p.name == *param_name
                        && self.is_type_copy(&p.type_)
                        && !crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
                }) {
                    continue;
                }
                // Pure forward-only wrappers must not re-seed MutBorrowed after strip_borrow.
                // Take/restore bodies still need MutBorrowed (`run_parallel` → `&mut DenseCsr`).
                if self.param_only_forwards_to_emitted_owned_callees(
                    func.body.as_slice(),
                    param_name,
                    func,
                ) || crate::compiler::multipass_bare_pass_demotion::param_forwards_fields_in_call_args_only(
                    func.body.as_slice(),
                    param_name,
                ) {
                    continue;
                }
                if self.current_struct_name.as_ref().is_some_and(|sn| {
                    func.parameters.iter().any(|p| {
                        p.name == *param_name && self.struct_is_owned_engine_key_facade(sn, p)
                    })
                }) {
                    continue;
                }
                self.inferred_mut_borrowed_params.insert(param_name.clone());
                self.inferred_borrowed_params.remove(param_name);
            }
        }
        // TryOp forwards consume the actual at the call site — re-run after IR/analyzer
        // borrow promotion so `process(data)?` wrappers keep owned formals.
        self.preserve_owned_formals_for_tryop_forwards(func);
    }


    /// Text map/set key params prefer `&str` when body-only lookup usage converges
    /// to Borrowed / str_ref. Owned `String` is reserved for explicit
    /// `collection_key_owned_params` marks (payload stores / dogfood keep-owned facades).
    ///
    /// Non-text keys (`QuestId`, `Key`, …) must **not** force owned formals — body-only
    /// lookup usage converges to `&T` (and must beat stale engine metadata `Owned`).
    pub(in crate::codegen::rust) fn is_collection_key_owned_param(
        &self,
        param: &Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
            return false;
        }
        if self.collection_key_owned_params.contains(&param.name) {
            return true;
        }
        if self.str_ref_optimized_params.contains(&param.name)
            || self.inferred_borrowed_params.contains(&param.name)
        {
            return false;
        }
        // Do not force owned String merely because the param is a HashMap lookup key —
        // that path caused `key: String` + `get(&key)` while callers held `&str`.
        let _ = func;
        false
    }

    /// Record the return type and the return-position list literals (ADR-0014: they are `Vec`s); reset per-function locals.
    fn set_return_type_and_list_positions(&mut self, func: &FunctionDecl<'ast>) {
        self.current_function_return_type = func.return_type.clone();
        self.idiom.text_option_locals.clear();
        self.idiom.text_piece_locals.clear();
        self.idiom.return_position_list_literals = match func.return_type.as_ref() {
            Some(t) if !matches!(t, Type::Reference(_) | Type::MutableReference(_)) && Self::holds_list(t) =>
            {
                Self::collect_return_position_lists(&func.body, t)
            }
            _ => Default::default(),
        };
    }
}
