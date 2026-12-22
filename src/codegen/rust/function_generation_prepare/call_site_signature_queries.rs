//! Per-call-site signature queries: visiting param call arguments, preregistered and registry signatures, owned non-copy formals.

use crate::analyzer::*;
use crate::codegen::rust::type_analysis;
use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    pub(super) fn for_each_param_call_argument_site<F>(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
        visit: &mut F,
    ) where
        F: FnMut(&crate::analyzer::FunctionSignature, usize),
    {
        for stmt in body {
            self.statement_for_each_param_call_argument_site(stmt, param_name, func, visit);
        }
    }


    fn statement_for_each_param_call_argument_site<F>(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        visit: &mut F,
    ) where
        F: FnMut(&crate::analyzer::FunctionSignature, usize),
    {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => {
                self.expression_for_each_param_call_argument_site(expr, param_name, func, visit);
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_for_each_param_call_argument_site(value, param_name, func, visit);
                if let Some(b) = else_block {
                    self.for_each_param_call_argument_site(b.as_slice(), param_name, func, visit);
                }
            }
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_for_each_param_call_argument_site(
                    condition, param_name, func, visit,
                );
                self.for_each_param_call_argument_site(
                    then_block.as_slice(),
                    param_name,
                    func,
                    visit,
                );
                if let Some(b) = else_block {
                    self.for_each_param_call_argument_site(b.as_slice(), param_name, func, visit);
                }
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_for_each_param_call_argument_site(
                    condition, param_name, func, visit,
                );
                self.for_each_param_call_argument_site(body.as_slice(), param_name, func, visit);
            }
            Statement::For { body, iterable, .. } => {
                self.expression_for_each_param_call_argument_site(
                    iterable, param_name, func, visit,
                );
                self.for_each_param_call_argument_site(body.as_slice(), param_name, func, visit);
            }
            Statement::Loop { body, .. } => {
                self.for_each_param_call_argument_site(body.as_slice(), param_name, func, visit);
            }
            Statement::Match { value, arms, .. } => {
                self.expression_for_each_param_call_argument_site(value, param_name, func, visit);
                for arm in arms {
                    self.expression_for_each_param_call_argument_site(
                        arm.body, param_name, func, visit,
                    );
                }
            }
            Statement::Assignment { value, .. } => {
                self.expression_for_each_param_call_argument_site(value, param_name, func, visit);
            }
            _ => {}
        }
    }


    fn global_free_call_signature_fallback_for_method(
        &self,
        object: &Expression<'ast>,
        method: &str,
    ) -> Option<crate::analyzer::FunctionSignature> {
        let Expression::Identifier { name, .. } = object else {
            return None;
        };
        // Typed locals are resolved by `method_call_signature_for_arg` first.
        // Untyped identifiers (`strings` after `use std::strings`) look up the
        // free-fn key only — no suffix homonym for `len`.
        let key = format!("{name}::{method}");
        self.get_signature_with_global(&key)
            .cloned()
            .or_else(|| self.signature_registry.get_signature(&key).cloned())
            .or_else(|| {
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(&key).cloned())
            })
    }


    pub(super) fn global_free_call_signature_fallback(
        &self,
        function: &Expression<'ast>,
    ) -> Option<crate::analyzer::FunctionSignature> {
        let global = self.global_signature_registry.as_ref()?;
        match function {
            Expression::Identifier { name, .. } => global
                .get_signature(name)
                .or_else(|| global.find_unique_signature_ending_with(name))
                .cloned(),
            Expression::FieldAccess { object, field, .. } => {
                let receiver = match &**object {
                    Expression::Identifier { name, .. } => Some(name.as_str()),
                    _ => None,
                }?;
                let key = format!("{receiver}::{field}");
                global
                    .get_signature(&key)
                    .or_else(|| global.find_unique_signature_ending_with(field))
                    .cloned()
            }
            _ => None,
        }
    }


    fn expression_for_each_param_call_argument_site<F>(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        visit: &mut F,
    ) where
        F: FnMut(&crate::analyzer::FunctionSignature, usize),
    {
        match expr {
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if Self::expr_is_param_or_string_add_lhs(arg, param_name)
                        || Self::expr_is_field_or_index_of_param(arg, param_name)
                    {
                        let sig = self
                            .method_call_signature_for_arg(object, method, i, func)
                            .or_else(|| {
                                self.global_free_call_signature_fallback_for_method(object, method)
                            });
                        if let Some(mut sig) = sig {
                            // P3.669: rewrite bare `get` → `json::get` for runtime-std
                            // oracle in demotion visitors (multipass MethodCall resolve).
                            let qualified = self.qualified_method_key(None, object, method);
                            if qualified.contains("::") && sig.name != qualified {
                                sig.name = qualified;
                            }
                            visit(&sig, i);
                        }
                    }
                }
                self.expression_for_each_param_call_argument_site(object, param_name, func, visit);
                for (_, arg) in arguments {
                    self.expression_for_each_param_call_argument_site(arg, param_name, func, visit);
                }
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let call_arg_count = arguments.len();
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if Self::expr_is_param_or_string_add_lhs(arg, param_name)
                        || Self::expr_is_field_or_index_of_param(arg, param_name)
                    {
                        let sig = self
                            .resolve_free_call_signature(function, Some(call_arg_count))
                            .or_else(|| self.global_free_call_signature_fallback(function));
                        if let Some(sig) = sig {
                            visit(&sig, i);
                        }
                    }
                }
                self.expression_for_each_param_call_argument_site(
                    function, param_name, func, visit,
                );
                for (_, arg) in arguments {
                    self.expression_for_each_param_call_argument_site(arg, param_name, func, visit);
                }
            }
            Expression::Binary { left, right, .. } => {
                self.expression_for_each_param_call_argument_site(left, param_name, func, visit);
                self.expression_for_each_param_call_argument_site(right, param_name, func, visit);
            }
            Expression::Unary { operand, .. } => {
                self.expression_for_each_param_call_argument_site(operand, param_name, func, visit);
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_for_each_param_call_argument_site(object, param_name, func, visit);
            }
            Expression::Index { object, index, .. } => {
                self.expression_for_each_param_call_argument_site(object, param_name, func, visit);
                self.expression_for_each_param_call_argument_site(index, param_name, func, visit);
            }
            Expression::Block { statements, .. } => {
                self.for_each_param_call_argument_site(
                    statements.as_slice(),
                    param_name,
                    func,
                    visit,
                );
            }
            _ => {}
        }
    }


    pub(in crate::codegen::rust) fn preregistered_free_call_arg_expects_borrow(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        let import_alias = self.import_fn_alias_map.contains_key(callee_name);
        let lookup = self.signature_lookup_callee_name(callee_name);
        let lookup_ref = lookup.as_ref();
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let skip_bare_homonym =
            crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                callee_name,
            );
        let keys: Vec<&str> = if import_alias {
            vec![lookup_ref]
        } else if skip_bare_homonym {
            vec![callee_name, lookup_ref]
        } else {
            vec![callee_name, simple, lookup_ref]
        };
        for key in keys {
            let Some(formals) = self.preregistered_free_function_emitted_params.get(key) else {
                continue;
            };
            if let Some(formal) = formals.get(arg_index) {
                return (formal.contains(": &") || formal.contains(": &'a "))
                    && !formal.contains(": &mut ")
                    && !formal.contains(": &'a mut ");
            }
        }
        for reg in [
            Some(&self.signature_registry),
            self.global_signature_registry
                .as_ref()
                .map(|arc| arc.as_ref()),
        ]
        .into_iter()
        .flatten()
        {
            let reg_keys: Vec<&str> = if import_alias {
                vec![lookup_ref]
            } else if skip_bare_homonym {
                vec![callee_name, lookup_ref]
            } else {
                vec![callee_name, simple, lookup_ref]
            };
            for key in reg_keys {
                let Some(sig) = reg
                    .get_signature(key)
                    .or_else(|| reg.lookup_method(key))
                    .or_else(|| {
                        if import_alias || skip_bare_homonym {
                            None
                        } else {
                            reg.find_unique_signature_ending_with(simple)
                        }
                    }).filter(|s| !s.has_self_receiver || callee_name.contains("::") || self.bare_call_is_sibling_method(simple)) // not a same-named method's formals
                else {
                    continue;
                };
                let pidx = sig.arg_param_index(arg_index);
                if let Some(local) = self.signature_registry.get_signature(callee_name) {
                    if crate::codegen::rust::signature_promotion::user_owned_slot_beats_stdlib_homonym(
                        local, sig, arg_index,
                    ) {
                        continue;
                    }
                }
                if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx) {
                    return true;
                }
            }
        }
        false
    }


    /// Preregistered codegen formals beat stale analyzer borrow metadata at call sites.
    pub(in crate::codegen::rust) fn preregistered_free_call_arg_emits_owned(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        let import_alias = self.import_fn_alias_map.contains_key(callee_name);
        let lookup = self.signature_lookup_callee_name(callee_name);
        let lookup_ref = lookup.as_ref();
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let skip_bare_homonym =
            crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                callee_name,
            );
        let keys: Vec<&str> = if import_alias {
            vec![lookup_ref, callee_name]
        } else if skip_bare_homonym {
            vec![callee_name, lookup_ref]
        } else {
            vec![callee_name, simple, lookup_ref]
        };
        for key in keys {
            let Some(formals) = self.preregistered_free_function_emitted_params.get(key) else {
                continue;
            };
            let Some(formal) = formals.get(arg_index) else {
                continue;
            };
            let emitted_mut = formal.contains(": &mut ") || formal.contains(": &'a mut ");
            if emitted_mut {
                return false;
            }
            return !((formal.contains(": &") || formal.contains(": &'a "))
                && !formal.contains(": &mut ")
                && !formal.contains(": &'a mut "));
        }
        false
    }


    /// Preregistered Rust formal is owned `String` (AsRef-runtime pin), not `&str`.
    pub(in crate::codegen::rust) fn preregistered_free_call_arg_emits_owned_string(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        if !self.preregistered_free_call_arg_emits_owned(callee_name, arg_index) {
            return false;
        }
        let import_alias = self.import_fn_alias_map.contains_key(callee_name);
        let lookup = self.signature_lookup_callee_name(callee_name);
        let lookup_ref = lookup.as_ref();
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let skip_bare_homonym =
            crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                callee_name,
            );
        let keys: Vec<&str> = if import_alias {
            vec![lookup_ref, callee_name]
        } else if skip_bare_homonym {
            vec![callee_name, lookup_ref]
        } else {
            vec![callee_name, simple, lookup_ref]
        };
        for key in keys {
            let Some(formal) = self
                .preregistered_free_function_emitted_params
                .get(key)
                .and_then(|formals| formals.get(arg_index))
            else {
                continue;
            };
            let ty = formal.split_once(':').map(|(_, t)| t.trim()).unwrap_or("");
            return ty == "String" || ty.starts_with("String ");
        }
        false
    }


    pub(super) fn free_call_arg_expects_borrow(&self, callee_name: &str, arg_index: usize) -> bool {
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        if !callee_name.contains("::") {
            if let Some(local) = self.signature_registry.get_signature(callee_name) {
                if let Some(g) = self.global_signature_registry.as_ref() {
                    if let Some(gs) = g
                        .get_signature(callee_name)
                        .or_else(|| g.find_unique_signature_ending_with(simple))
                    {
                        if crate::codegen::rust::signature_promotion::user_owned_slot_beats_stdlib_homonym(
                            local, gs, arg_index,
                        ) {
                            return self.signature_param_expects_borrow(local, arg_index);
                        }
                    }
                }
            }
        }
        let registry_borrow = if let Some(g) = self.global_signature_registry.as_ref() {
            g.get_signature(callee_name)
                .or_else(|| g.lookup_method(callee_name))
                .or_else(|| g.find_unique_signature_ending_with(simple))
                .map(|sig| self.signature_param_expects_borrow(sig, arg_index))
        } else {
            None
        };
        if registry_borrow == Some(true) {
            return true;
        }
        if self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index) {
            return true;
        }
        if let Some(sig) = self
            .signature_registry
            .get_signature(callee_name)
            .or_else(|| self.signature_registry.lookup_method(callee_name))
            .or_else(|| self.signature_registry.find_unique_signature_ending_with(simple))
        {
            return self.signature_param_expects_borrow(sig, arg_index);
        }
        registry_borrow.unwrap_or(false)
    }


    pub(super) fn signature_param_expects_borrow(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        let pidx = sig.arg_param_index(arg_index);
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return false;
        }
        if crate::codegen::rust::stdlib_method_traits::runtime_wj_owned_rust_borrowed_param(
            sig, arg_index,
        ) {
            return true;
        }
        if sig
            .param_types
            .get(pidx)
            .is_some_and(|t| matches!(t, Type::Reference(_)))
        {
            return true;
        }
        if sig
            .formal_param_types
            .get(pidx)
            .is_some_and(|t| matches!(t, Type::Reference(_)))
        {
            return true;
        }
        if sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            == Some(true)
        {
            return true;
        }
        if sig
            .forwarding_borrow_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            .unwrap_or(false)
        {
            return true;
        }
        // Analyzer ownership on WJ bare formals (e.g. `process(items)` readonly → Borrowed)
        // before codegen refreshes `param_types` / `emitted_rust_ref_params`.
        matches!(
            sig.param_ownership.get(pidx).copied(),
            Some(crate::analyzer::OwnershipMode::Borrowed)
        )
    }


    pub(super) fn signature_param_expects_mut_borrow(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        let pidx = sig.arg_param_index(arg_index);
        if sig
            .param_types
            .get(pidx)
            .is_some_and(|t| matches!(t, Type::MutableReference(_)))
        {
            return true;
        }
        if sig
            .formal_param_types
            .get(pidx)
            .is_some_and(|t| matches!(t, Type::MutableReference(_)))
        {
            return true;
        }
        // Cross-file: defining module recorded emitted `&mut T` for this user-arg slot.
        // Indices are user-param positions (excluding `self`), matching call-site `arg_index`.
        if self
            .function_emitted_mut_arg_indices
            .get(sig.name.as_str())
            .is_some_and(|set| set.contains(&arg_index))
        {
            return true;
        }
        // Owned `mut T` AppDeps formals also analyze as MutBorrowed — they are not
        // `&mut T` call-site contracts.
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return false;
        }
        matches!(
            crate::codegen::rust::call_signature_resolution::effective_param_ownership(sig, pidx,),
            crate::analyzer::OwnershipMode::MutBorrowed
        )
    }


    pub(super) fn callee_name_from_call_function(&self, function: &Expression<'ast>) -> Option<String> {
        match function {
            Expression::Identifier { name, .. } => Some(name.clone()),
            Expression::FieldAccess { object, field, .. } => {
                if let Some(prefix) = self.callee_name_from_call_function(object) {
                    Some(format!("{}::{}", prefix, field))
                } else {
                    Some(field.clone())
                }
            }
            _ => None,
        }
    }


    pub(super) fn method_call_arg_formal_is_owned_non_copy(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // P3.669: runtime-std shared-ref slots are not owned method args for demotion.
        if let Some(sig) = self.method_call_signature_for_arg(object, method, arg_index, func) {
            let runtime_key =
                self.qualified_method_key(None, object, method);
            if crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                &self.signature_registry,
                &runtime_key,
                Some(&sig),
                arg_index,
            ) {
                return false;
            }
        }
        if let Some(rt) = self.mc_infer_method_receiver_type_name(object) {
            let qualified = format!("{rt}::{method}");
            // Field-mutating / emitted `&mut T` slots are not owned contracts
            // (`Host::take_edges(csr: DenseCsr)` → `csr: &mut DenseCsr`).
            let ast_field_written = self
                .struct_method_ast_param_field_written
                .get(rt.as_str())
                .and_then(|methods| methods.get(method))
                .and_then(|flags| flags.get(arg_index))
                .copied()
                == Some(true);
            let emitted_mut = self
                .function_emitted_mut_arg_indices
                .get(qualified.as_str())
                .is_some_and(|set| set.contains(&arg_index))
                || self
                    .function_emitted_mut_arg_indices
                    .get(method)
                    .is_some_and(|set| set.contains(&arg_index));
            if ast_field_written || emitted_mut {
                return false;
            }
            // Owned WJ `string` formals count (P3.601): builder forwards like
            // `render_grid(left)` → `Tile::value_html(left)` need
            // `param_has_owning_method_use` so free-fn Into can fire. Text was
            // previously excluded here and only handled via weaker sig refresh.
            if self
                .struct_method_ast_formal_param_types
                .get(rt.as_str())
                .and_then(|methods| methods.get(method))
                .and_then(|formals| formals.get(arg_index))
                .is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && !self.is_type_copy(t)
                })
            {
                return true;
            }
        }
        if let Some(sig) = self.method_call_signature_for_arg(object, method, arg_index, func) {
            let pidx = sig.arg_param_index(arg_index);
            if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx) {
                return false;
            }
            // Codegen-confirmed owned formals beat stale analyzer Borrowed on bare Custom.
            if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&sig, pidx) {
                return true;
            }
            // WJ AST owned non-Copy formals beat stale analyzer `Reference(T)` + Borrowed
            // when codegen has not recorded shared-ref emission (multipass builder wrappers:
            // `Column` → `Table::column(col)`). Never claim owned over callee
            // `&mut T` convergence (`Cache::clear(grid: &mut Grid)`).
            let codegen_confirmed_shared_ref = sig
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(pidx))
                .copied()
                == Some(true);
            // Completed `&` / `&mut` emission always wins over stale analyzer Owned on
            // bare WJ formals (take/restore → `&mut DenseCsr`).
            if codegen_confirmed_shared_ref {
                return false;
            }
            if sig
                .param_types
                .get(pidx)
                .is_some_and(|t| matches!(t, Type::MutableReference(_)))
            {
                return false;
            }
            if matches!(
                sig.param_ownership.get(pidx),
                Some(OwnershipMode::MutBorrowed)
            ) {
                if crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                    &sig, pidx,
                ) {
                    return true;
                }
                if sig.formal_param_type(pidx).is_some_and(|t| {
                    matches!(t, Type::Custom(_))
                        && !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                }) {
                    return true;
                }
                return false;
            }
            let stale_shared_ref_only = sig
                .param_types
                .get(pidx)
                .is_some_and(|t| matches!(t, Type::Reference(_)))
                && matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Borrowed));
            if stale_shared_ref_only {
                // Converged readonly (`key.bytes.len()`): Borrowed + Reference(T) is the
                // target contract, not stale metadata. Claiming owned here blocks delegation
                // formal demotion (LsmEngine → MemoryEngine::get) before callee codegen runs.
                return false;
            }
            // Analyzer-owned consumption on bare AST formals beats stale Reference(T)
            // (`Table::column(col)` builder gate).
            if matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Owned))
                && sig.formal_param_type(pidx).is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && !self.is_type_copy(t)
                        && !crate::codegen::rust::types::is_windjammer_text_type(t)
                })
            {
                return true;
            }
            if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx) {
                return false;
            }
            let param_types_ref = sig
                .param_types
                .get(pidx)
                .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)));
            let emitted_shared_ref = sig
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(pidx))
                .copied()
                == Some(true);
            // Codegen-confirmed ref formals only — stale analyzer Borrowed on bare
            // Custom must not beat owned AST formals (TableColumn builder gate).
            let converged_ref = param_types_ref || emitted_shared_ref;
            if converged_ref {
                return false;
            }
            // Bare WJ owned non-Copy formals still move at store APIs even when analyzer
            // left Borrowed/`Reference(T)` from sibling readonly methods. Prefer the AST
            // formal over stale convergence so multiparam store forwards demote correctly
            // (regression-047 `apply_patch_put` → `apply_put(key, …)`).
            // Converged readonly: Borrowed + Reference(T) without owned consumption.
            if matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Borrowed))
                && sig
                    .param_types
                    .get(pidx)
                    .is_some_and(|t| matches!(t, Type::Reference(_)))
            {
                return false;
            }
            // Analyzer-owned consumption beats stale Reference(T) on bare AST formals
            // (`Table::column(col)` builder gate).
            if matches!(sig.param_ownership.get(pidx), Some(OwnershipMode::Owned))
                && sig.formal_param_type(pidx).is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && !self.is_type_copy(t)
                        && !crate::codegen::rust::types::is_windjammer_text_type(t)
                })
            {
                return true;
            }
            if sig.formal_param_type(pidx).is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && !self.is_type_copy(t)
                    && !crate::codegen::rust::types::is_windjammer_text_type(t)
            }) {
                return true;
            }
            if sig.formal_param_type(pidx).is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && !type_analysis::is_copy_type(t)
            }) {
                return true;
            }
        }
        // AST fallback when the callee signature is not yet in the registry (cross-module
        // `PatchPart::apply_put` while generating `LsmStore::apply_patch_put`).
        let rt = if let Expression::Identifier { name, .. } = object {
            if name == "self" && self.in_impl_block {
                self.current_struct_name.clone()
            } else {
                self.infer_local_binding_type_name(func.body.as_slice(), name)
                    .or_else(|| self.infer_type_name(object))
            }
        } else {
            self.mc_infer_method_receiver_type_name(object)
                .or_else(|| self.infer_type_name(object))
        };
        let Some(rt) = rt else {
            return false;
        };
        // Include text formals (P3.601): same as the early AST path above so builder
        // forwards into `string` slots count as owning when registry lookup missed.
        self.struct_method_ast_formal_param_types
            .get(&rt)
            .and_then(|methods| methods.get(method))
            .and_then(|formals| formals.get(arg_index))
            .is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && !self.is_type_copy(t)
            })
            && self
                .struct_method_ast_param_field_written
                .get(&rt)
                .and_then(|methods| methods.get(method))
                .and_then(|flags| flags.get(arg_index))
                .copied()
                != Some(true)
    }


    pub(super) fn method_call_signature_for_arg(
        &self,
        object: &Expression<'ast>,
        method: &str,
        _arg_index: usize,
        func: &FunctionDecl<'ast>,
    ) -> Option<crate::analyzer::FunctionSignature> {
        let receiver_type = if let Expression::Identifier { name, .. } = object {
            if name == "self" && self.in_impl_block {
                self.current_struct_name.clone()
            } else {
                self.infer_local_binding_type_name(func.body.as_slice(), name)
                    .or_else(|| self.infer_type_name(object))
            }
        } else {
            self.mc_infer_method_receiver_type_name(object)
                .or_else(|| self.infer_type_name(object))
        };
        // Module-qualified stdlib (`strings.len(json)`) is a MethodCall on an
        // untyped identifier — `{module}::{method}` is the free-fn key.
        if receiver_type.is_none() {
            return self.global_free_call_signature_fallback_for_method(object, method);
        }
        let rt = receiver_type.as_ref()?;
        // `Vec<T>::push` / `HashMap<K,V>::get` must resolve to the stdlib base key
        // (`Vec::push`) — same peel as `resolve_function_signature` Step 3a.
        // Field-receiver formals (`out.columns.push(col)`) used to miss and fall
        // back to a `method == "push"` name heuristic.
        let base = rt.split('<').next().unwrap_or(rt.as_str());
        let qualified = format!("{rt}::{method}");
        let base_qualified = format!("{base}::{method}");
        let mut sig = self
            .lookup_method_signature(rt, method)
            .or_else(|| {
                if base != rt {
                    self.lookup_method_signature(base, method)
                } else {
                    None
                }
            })
            .map(|ms| ms.to_function_signature())
            .or_else(|| self.get_signature_with_global(&qualified).cloned())
            .or_else(|| self.signature_registry.get_signature(&qualified).cloned())
            .or_else(|| {
                if base != rt {
                    self.get_signature_with_global(&base_qualified)
                        .cloned()
                        .or_else(|| {
                            self.signature_registry
                                .get_signature(&base_qualified)
                                .cloned()
                        })
                } else {
                    None
                }
            })?;
        // Prefer defining-module codegen refresh (`emitted_rust_ref_params`) over the
        // importer's analysis stub — never take local-only when global has emission.
        if let Some(reg) = self.get_signature_with_global(&qualified).or_else(|| {
            if base != rt {
                self.get_signature_with_global(&base_qualified)
            } else {
                None
            }
        }) {
            Self::merge_registry_sig_into_method_sig(&mut sig, reg);
        }
        if let Some(global) = self.global_signature_registry.as_ref() {
            crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
                global, method, &mut sig,
            );
        }
        Some(sig)
    }
}
