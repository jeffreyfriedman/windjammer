//! Owned sibling calls, method-arg borrow expectations, engine-key facades and pure forwarding delegates.

use crate::codegen::rust::type_analysis;
use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// True when the body forwards `param_name` to a sibling method whose WJ formal is
    /// owned (patch_put/hot_put), excluding converged borrow-only callees (has_key).
    pub(in crate::codegen::rust) fn param_passes_to_wj_owned_sibling_call(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_to_wj_owned_sibling_call(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    fn statement_passes_to_wj_owned_sibling_call(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_passes_to_wj_owned_sibling_call(expr, param_name, func),
            Statement::Return { .. } => false,
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_to_wj_owned_sibling_call(condition, param_name, func)
                    || self.param_passes_to_wj_owned_sibling_call(
                        then_block.as_slice(),
                        param_name,
                        func,
                    )
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passes_to_wj_owned_sibling_call(b.as_slice(), param_name, func)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_to_wj_owned_sibling_call(condition, param_name, func)
                    || self.param_passes_to_wj_owned_sibling_call(body.as_slice(), param_name, func)
            }
            Statement::For { body, iterable, .. } => {
                self.expression_passes_to_wj_owned_sibling_call(iterable, param_name, func)
                    || self.param_passes_to_wj_owned_sibling_call(body.as_slice(), param_name, func)
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_passes_to_wj_owned_sibling_call(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passes_to_wj_owned_sibling_call(b.as_slice(), param_name, func)
                    })
            }
            Statement::Loop { body, .. } => {
                self.param_passes_to_wj_owned_sibling_call(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_passes_to_wj_owned_sibling_call(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_to_wj_owned_sibling_call(arm.body, param_name, func)
                    })
            }
            // Builder wrappers: `self.table = self.table.column(col)` forwards `col` into
            // an owned callee formal — must not demote to `&TableColumn` (component library).
            Statement::Assignment { value, .. } => {
                self.expression_passes_to_wj_owned_sibling_call(value, param_name, func)
            }
            _ => false,
        }
    }


    fn expression_passes_to_wj_owned_sibling_call(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match expr {
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                let is_self_receiver = matches!(
                    &**object,
                    Expression::Identifier { name, .. } if name == "self"
                );
                let is_self_field_receiver = matches!(
                    &**object,
                    Expression::FieldAccess { object: inner, .. }
                        if matches!(
                            &**inner,
                            Expression::Identifier { name, .. } if name == "self"
                        )
                );
                // Locals like `patch.apply_delete(key)` and `self.hot.put_value(key)` must
                // keep the param owned when the *emitted* callee contract is owned. Do not use
                // same-impl AST name lookup for non-self receivers — `self.engine.get(key)`
                // would falsely match `Self::get` and block borrow demotion (regression-046).
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if !matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                        // Nested calls in method args (`ServerResponse::error(..., error_json(message))`)
                        // and chained receivers (`.header(...)`) must still be visited.
                        if self.expression_passes_to_wj_owned_sibling_call(arg, param_name, func) {
                            return true;
                        }
                        continue;
                    }
                    if is_self_receiver {
                        if self.method_call_sibling_ast_expects_owned_arg(object, method, i, func) {
                            return true;
                        }
                    } else if is_self_field_receiver
                        || matches!(
                            &**object,
                            Expression::Identifier { .. }
                                | Expression::Index { .. }
                                | Expression::FieldAccess { .. }
                        )
                    {
                        if self.method_call_arg_expects_borrow(object, method, i, func) {
                            // Codegen-confirmed `&T` callee — allow outer formal demotion.
                        } else if self.method_call_callee_emits_owned_arg(object, method, i, func) {
                            return true;
                        }
                    }
                }
                self.expression_passes_to_wj_owned_sibling_call(object, param_name, func)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let call_arg_count = arguments.len();
                // Recursive / same-fn calls must not keep-owned via sibling detection —
                // that freezes Owned formals while field-read analysis still drives
                // call-site `&policy` (dogfood recursive resolve_check).
                let is_recursive_self = match &**function {
                    Expression::Identifier { name, .. } => name == &func.name,
                    Expression::FieldAccess { field, .. } => field == &func.name,
                    _ => false,
                };
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if !matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                        if self.expression_passes_to_wj_owned_sibling_call(arg, param_name, func) {
                            return true;
                        }
                        continue;
                    }
                    if is_recursive_self {
                        continue;
                    }
                    if self.free_call_callee_emits_owned_arg_with_call_count(
                        function,
                        i,
                        Some(call_arg_count),
                    ) {
                        return true;
                    }
                }
                self.expression_passes_to_wj_owned_sibling_call(function, param_name, func)
            }
            Expression::StructLiteral { fields, .. } => fields.iter().any(|(_, value)| {
                self.expression_passes_to_wj_owned_sibling_call(value, param_name, func)
            }),
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                elements.iter().any(|elem| {
                    self.expression_passes_to_wj_owned_sibling_call(elem, param_name, func)
                })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_passes_to_wj_owned_sibling_call(left, param_name, func)
                    || self.expression_passes_to_wj_owned_sibling_call(right, param_name, func)
            }
            Expression::Unary { operand, .. } => {
                self.expression_passes_to_wj_owned_sibling_call(operand, param_name, func)
            }
            Expression::Block { statements, .. } => {
                self.param_passes_to_wj_owned_sibling_call(statements.as_slice(), param_name, func)
            }
            _ => false,
        }
    }


    /// Stdlib runtime free-fn contract (`json::to_string(value: T)` owned) beats a
    /// MutBorrowed `to_string` homonym that multipass stored under the same key.
    fn prefer_runtime_std_owned_free_fn(
        receiver: &str,
        key: &str,
        resolved: Option<crate::analyzer::FunctionSignature>,
    ) -> Option<crate::analyzer::FunctionSignature> {
        let stdlib = crate::analyzer::SignatureRegistry::stdlib();
        if !stdlib.has_runtime_std_module(receiver) {
            return resolved;
        }
        let Some(boundary) = stdlib.get_signature(key).cloned() else {
            return resolved;
        };
        let boundary_owned_free = !boundary.has_self_receiver
            && matches!(
                boundary.param_ownership.first(),
                Some(crate::analyzer::OwnershipMode::Owned)
            );
        if !boundary_owned_free {
            return resolved;
        }
        let collided = resolved.as_ref().is_none_or(|sig| {
            sig.has_self_receiver
                || matches!(
                    sig.param_ownership.first(),
                    Some(crate::analyzer::OwnershipMode::MutBorrowed)
                )
        });
        if collided {
            Some(boundary)
        } else {
            resolved
        }
    }


    pub(super) fn resolve_free_call_signature(
        &self,
        function: &Expression<'ast>,
        call_arg_count: Option<usize>,
    ) -> Option<crate::analyzer::FunctionSignature> {
        match function {
            Expression::Identifier { name, .. } => {
                let simple = name.rsplit("::").next().unwrap_or(name.as_str());
                call_arg_count
                    .and_then(|n| {
                        self.find_signature_by_name_and_arg_count_with_global(name, n)
                            .cloned()
                    })
                    .or_else(|| self.get_signature_with_global(name).cloned())
                    .or_else(|| self.signature_registry.get_signature(name).cloned())
                    .or_else(|| {
                        self.signature_registry
                            .find_unique_signature_ending_with(simple)
                            .cloned()
                    })
                    .or_else(|| {
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.find_unique_signature_ending_with(simple).cloned())
                    })
            }
            Expression::FieldAccess { object, field, .. } => {
                let type_or_module = match &**object {
                    Expression::Identifier { name, .. } => Some(name.as_str()),
                    _ => None,
                };
                type_or_module.and_then(|receiver| {
                    let key = format!("{receiver}::{field}");
                    let resolved = call_arg_count
                        .and_then(|n| {
                            self.find_signature_by_name_and_arg_count_with_global(&key, n)
                                .cloned()
                        })
                        .or_else(|| self.get_signature_with_global(&key).cloned())
                        .or_else(|| self.signature_registry.get_signature(&key).cloned())
                        .or_else(|| self.signature_registry.lookup_method(&key).cloned());
                    // Runtime free fns (`json::to_string(value: T)` owned) must beat a
                    // collided `to_string` homonym (`&mut self`) stored under the same
                    // key. That homonym made notes-api `note` a `&mut Note`.
                    Self::prefer_runtime_std_owned_free_fn(receiver, &key, resolved)
                })
            }
            _ => None,
        }
    }


    fn free_call_callee_emits_owned_arg_with_call_count(
        &self,
        function: &Expression<'ast>,
        arg_index: usize,
        call_arg_count: Option<usize>,
    ) -> bool {
        let callee_name = match function {
            Expression::Identifier { name, .. } => name.as_str(),
            Expression::FieldAccess { field, .. } => field.as_str(),
            _ => "",
        };
        let Some(sig) = self.resolve_free_call_signature(function, call_arg_count) else {
            // library multipass may omit extern stubs from the registry
            // while preparing wrappers — fall back to WJ AST bare owned formals.
            return !callee_name.is_empty()
                && self.free_function_ast_arg_is_owned_wj_formal(callee_name, arg_index);
        };
        let pidx = sig.arg_param_index(arg_index);
        // Completed codegen `&` / `&mut` emission wins over WJ AST bare formals
        // (take/restore emits `&mut DenseCsr` despite `csr: DenseCsr` in source).
        if sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            == Some(true)
        {
            return false;
        }
        // Converged Borrowed / MutBorrowed / `&T` / `&mut T` beats AST `Custom` ⇒ owned
        // (BT peers `tick_decorator` → `tick_node`: source still says `tree: Tree`
        // while analyzer/multipass demoted both — often to MutBorrowed for non-Copy Custom).
        // Treating AST bare as owned froze mutual recursion as Owned + `tree.clone()`.
        if matches!(
            sig.param_ownership.get(pidx),
            Some(
                crate::analyzer::OwnershipMode::Borrowed
                    | crate::analyzer::OwnershipMode::MutBorrowed
            )
        ) || sig
            .param_types
            .get(pidx)
            .or_else(|| sig.formal_param_types.get(pidx))
            .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
        {
            return false;
        }
        // Multipass: when emission flags are unset/false, WJ AST bare owned Custom/Vec
        // and registry bare slots defeat stale Borrowed stubs.
        if !callee_name.is_empty()
            && self.free_function_ast_arg_is_owned_wj_formal(callee_name, arg_index)
        {
            return true;
        }
        if crate::codegen::rust::signature_promotion::wj_registry_bare_owned_formal_slot(&sig, pidx)
        {
            return true;
        }
        crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&sig, pidx)
            || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(&sig, pidx)
            || crate::codegen::rust::signature_promotion::bare_formal_is_vec_or_map(&sig, pidx)
            || (matches!(
                sig.param_ownership.get(pidx),
                Some(crate::analyzer::OwnershipMode::Owned)
            ) && sig
                .formal_param_type(pidx)
                .or_else(|| sig.param_types.get(pidx))
                .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_))))
    }


    /// True when `object.method(...)` resolves to an owned-self method (builder / consume).
    pub(super) fn method_call_receiver_expects_owned_self(
        &self,
        object: &Expression<'ast>,
        method: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let Some(sig) = self.method_call_signature_for_arg(object, method, 0, func) else {
            return false;
        };
        if !sig.has_self_receiver {
            return false;
        }
        let receiver_type = self
            .infer_type_name(object)
            .or_else(|| {
                if let Expression::Identifier { name, .. } = object {
                    self.infer_local_binding_type_name(func.body.as_slice(), name)
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let qualified = if receiver_type.is_empty() {
            method.to_string()
        } else {
            format!("{receiver_type}::{method}")
        };
        self.method_requires_consuming_self_receiver(&qualified, &sig)
            || matches!(
                sig.param_ownership.first(),
                Some(crate::analyzer::OwnershipMode::Owned)
            )
    }


    pub(super) fn method_call_arg_expects_borrow(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // PascalCase method on a type path is an enum variant constructor (`Value::Text`) —
        // payload args are moved, not borrowed.
        if method
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
        {
            return false;
        }
        if let Some(sig) = self.method_call_signature_for_arg(object, method, arg_index, func) {
            let pidx = sig.arg_param_index(arg_index);
            if sig
                .forwarding_borrow_params
                .as_ref()
                .and_then(|flags| flags.get(pidx))
                .copied()
                == Some(true)
            {
                return true;
            }
            if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx) {
                return true;
            }
            // P3.669: runtime-std baseline (`json::get` `&Value`) beats layered WJ Owned
            // stubs / bare `get` homonyms that otherwise look like owned emitters.
            // Prefer module-qualified key — multipass often resolves MethodCall sig.name
            // as bare `get` with Owned WJ stub.
            let runtime_key =
                self.qualified_method_key(None, object, method);
            let runtime_borrow = crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                &self.signature_registry,
                &runtime_key,
                Some(&sig),
                arg_index,
            ) || (runtime_key != sig.name
                && crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                    &self.signature_registry,
                    &sig.name,
                    Some(&sig),
                    arg_index,
                ));
            if runtime_borrow {
                return true;
            }
            if self.method_call_callee_emits_owned_arg(object, method, arg_index, func) {
                return false;
            }
            // WJ AST owned non-copy formals are not borrowing callees for delegation
            // decisions unless ownership is Borrowed/MutBorrowed (analyzer) or codegen
            // already recorded an emitted `&T` formal. Same-impl static methods like
            // `FpsCamera::collides(grid: VoxelGrid)` analyze as Borrowed before codegen
            // refreshes `param_types` to `Reference(VoxelGrid)`.
            if sig.formal_param_type(pidx).is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && !type_analysis::is_copy_type(t)
            }) {
                let emitted_ref = sig
                    .emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(pidx))
                    .copied();
                let param_types_ref = sig
                    .param_types
                    .get(pidx)
                    .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)));
                if emitted_ref == Some(true)
                    || (param_types_ref
                        && matches!(
                            sig.param_ownership.get(pidx),
                            Some(
                                crate::analyzer::OwnershipMode::Borrowed
                                    | crate::analyzer::OwnershipMode::MutBorrowed
                            )
                        ))
                {
                    return true;
                }
                if emitted_ref == Some(false)
                    || matches!(
                        sig.param_ownership.get(pidx),
                        Some(crate::analyzer::OwnershipMode::Owned)
                    )
                {
                    return false;
                }
                if self.signature_param_expects_borrow(&sig, arg_index) {
                    return true;
                }
                return false;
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
            if self.signature_param_expects_borrow(&sig, arg_index) {
                return true;
            }
            return false;
        }
        self.method_has_forwarding_borrow_param(method, arg_index)
    }


    pub(super) fn method_call_arg_expects_mut_borrow(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if self
            .method_call_signature_for_arg(object, method, arg_index, func)
            .is_some_and(|sig| self.signature_param_expects_mut_borrow(&sig, arg_index))
        {
            return true;
        }
        // Cross-file fallback: defining module recorded `&mut T` before sig merge converges.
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
        if let Some(rt) = receiver_type {
            let qualified = format!("{rt}::{method}");
            if self
                .function_emitted_mut_arg_indices
                .get(qualified.as_str())
                .is_some_and(|set| set.contains(&arg_index))
            {
                return true;
            }
            // WJ AST field writes on the callee formal → emits `&mut` (take/restore),
            // even before that method's formals are refreshed into the registry.
            if self
                .struct_method_ast_param_field_written
                .get(&rt)
                .and_then(|methods| methods.get(method))
                .and_then(|flags| flags.get(arg_index))
                .copied()
                == Some(true)
            {
                return true;
            }
        }
        false
    }


    /// Fallback when receiver type inference fails (e.g. `latest.has_key(key)` after vec index).
    fn method_has_forwarding_borrow_param(&self, method: &str, arg_index: usize) -> bool {
        self.method_signatures_by_type.values().any(|methods| {
            methods.get(method).is_some_and(|ms| {
                ms.forwarding_borrow_params
                    .get(arg_index)
                    .copied()
                    .unwrap_or(false)
            })
        })
    }


    /// Multi-method store/lookup facades keep owned non-Copy custom formals (regression-046).
    ///
    /// Signature-driven: if this impl declares the same owned non-Copy custom type on
    /// ≥2 methods' formals, callers borrow at the outer edge and callees keep owned.
    /// No hardcoded method-name lists.
    pub(in crate::codegen::rust) fn struct_is_owned_engine_key_facade(
        &self,
        struct_name: &str,
        param: &crate::parser::Parameter,
    ) -> bool {
        if param.name == "self" || self.is_type_copy(&param.type_) {
            return false;
        }
        let Type::Custom(type_name) = &param.type_ else {
            return false;
        };
        let Some(methods) = self.struct_method_ast_formal_param_types.get(struct_name) else {
            // No AST formals yet — do NOT invent an owned-key facade from registry /
            // engine metadata alone. Stale `Owned QuestId` on `is_quest_active` would
            // otherwise force owned formals while the body only does `map.get(id)`
            // (defining-module must converge to `&QuestId`).
            return false;
        };
        let methods_with_owned_same_type = methods
            .values()
            .filter(|formals| {
                formals.iter().any(|t| {
                    matches!(t, Type::Custom(n) if n == type_name)
                        && !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && !self.is_type_copy(t)
                })
            })
            .count();
        methods_with_owned_same_type >= 2
            && self.struct_has_owned_key_field_lookup.contains(struct_name)
            && (self
                .struct_has_owned_key_sibling_wrapper
                .contains(struct_name)
                || methods_with_owned_same_type >= 3)
    }


    /// Facade keeps owned formals except non-self owned-forward delegates (`latest.has_key(key)`).
    pub(in crate::codegen::rust) fn param_keeps_owned_engine_key_facade(
        &self,
        struct_name: &str,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // Map/set key-only params must emit `&T` (HashMap::get `&K`) — never keep-owned.
        if self.param_only_forwarded_to_collection_key_callee(
            func.body.as_slice(),
            &param.name,
            func,
        ) {
            return false;
        }
        self.struct_is_owned_engine_key_facade(struct_name, param)
            && !self.param_should_emit_borrowed_delegation_formal(param, func)
    }


    /// True when `param_name` appears in an `if` condition expression in `func`.
    pub(in crate::codegen::rust) fn body_forwards_param_in_if_condition(
        &self,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        func.body.iter().any(|stmt| {
            matches!(
                stmt,
                Statement::If { condition, .. }
                    if self.expr_mentions_param_name(param_name, condition)
            )
        })
    }


    /// True when a non-`self` param should emit `&T`/`&str` because the body only forwards to borrowing callees.
    ///
    /// Also true for single-arg helpers that only forward to an **owned** method on a non-`self`
    /// receiver (`latest.has_key(key)`): emit `&Key` and clone at the owned call site so outer
    /// forward-ref callers can borrow (`key_in_latest_base(&key)`). Self-sibling owned wrappers
    /// (`has_key` → `self.get`) stay owned via `param_passes_to_wj_owned_sibling_call`.
    pub(in crate::codegen::rust) fn param_should_emit_borrowed_delegation_formal(
        &self,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let key = (func.name.to_string(), param.name.clone());
        if let Some(cached) = self
            .borrow_delegation_formal_cache
            .borrow()
            .get(&key)
            .copied()
        {
            return cached;
        }
        {
            let mut in_progress = self.borrow_delegation_formal_in_progress.borrow_mut();
            if in_progress.contains(&key) {
                // Reentrant query (e.g. param_keeps_owned_engine_key_facade during formal
                // emission): return conservative false instead of infinite recursion.
                return false;
            }
            in_progress.insert(key.clone());
        }
        let result = self.param_should_emit_borrowed_delegation_formal_body(param, func);
        self.borrow_delegation_formal_in_progress
            .borrow_mut()
            .remove(&key);
        self.borrow_delegation_formal_cache
            .borrow_mut()
            .insert(key, result);
        result
    }


    fn param_should_emit_borrowed_delegation_formal_body(
        &self,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // Copy scalars (`usize`/`i32`/…) always pass by value — never demote to `&T`
        // for Vec::contains forwarding (auto_ref_deref_copy).
        if crate::type_classification::is_copy_pass_by_value_formal(&param.type_) {
            return false;
        }
        // keep-owned: opaque cross-module `&T` wrappers and Vec→`&[T]`
        // AsRef adapters. P3.669: pure Custom→same-type shared-ref forwarders
        // (`take_field(value: Value)` → `json.get(&Value)`) must demote instead.
        if (self.param_cross_module_borrowed_callee_keeps_owned_formal(
            func.body.as_slice(),
            &param.name,
            func,
        ) && !self.param_pure_custom_same_type_shared_ref_should_demote(param, func))
            || self.param_runtime_wj_owned_rust_borrowed_forces_owned_formal(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            return false;
        }
        let non_self_facade = self.param_is_non_self_forward_facade_borrow_candidate(param, func);
        let only_as_call_arg =
            self.param_only_used_as_call_argument(func.body.as_slice(), &param.name, func);
        let to_owned_sibling =
            self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func);
        let to_owned_method =
            self.param_passed_to_owned_non_copy_method_arg(func.body.as_slice(), &param.name, func);
        // Multi-param helpers that only forward into owned store methods (`apply_patch_put`
        // → `apply_put` / `put_value`): emit `&T` + clone so outer forward-ref callers can
        // borrow (`put_value` → `apply_patch_put(&key, value)`). Single-param mixed
        // forwards (`apply_patch_delete`) keep owned (count < 2).
        // Note: do not require `non_self_facade` here — that helper gates on
        // `!to_owned_sibling`, which is true for store forwards and would never fire.
        // Prefer `to_owned_sibling` (emitted-contract aware) over `to_owned_method`, which
        // can miss when analyzer marks Borrowed on bare owned AST formals.
        // Outer forward-ref facades (`put_value` → `if key_in_latest_base(key)`) must
        // keep owned formals for *all* non-self params — demoting only `value` while
        // keeping `key` owned breaks asymmetric call-site borrow (`&value`).
        // Pure store helpers (`apply_patch_put`) have no forward-ref keep-owned params.
        let any_forward_ref_keep_owned = func.parameters.iter().any(|p| {
            p.name != "self"
                && self.param_has_forward_ref_keep_owned(func.body.as_slice(), &p.name, func)
        });
        let multiparam_store_forward_borrow = only_as_call_arg
            && (to_owned_method || to_owned_sibling)
            && self.count_non_self_params(func) >= 2
            && !func.body.is_empty()
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.is_type_copy(&param.type_)
            && !any_forward_ref_keep_owned
            // Store/impl method forwards only (`self.apply_put(key, …)`). Free-function
            // composition helpers (`handle(deps)` → `create_export_job(deps)`) must keep
            // owned Custom formals — not demote to `&AppDeps` + `.clone()`.
            && (self.param_passed_to_self_or_field_receiver_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            ) || self.param_passed_to_owned_self_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            ));
        // Exclusive non-self owned forward to a local receiver (`latest.has_key(key)`):
        // emit `&T` + clone so outer forward-ref callers can borrow. Self-sibling wrappers
        // (`has_key` → `self.get`) still hit `to_owned_sibling` but must keep owned formals.
        let non_self_owned_forward = only_as_call_arg
            && to_owned_method
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && self.param_passed_to_non_self_receiver_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_passed_to_self_or_field_receiver_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_passed_to_other_param_receiver_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            )
            // `out.columns.push(col)` consumes owned `col` — do not demote the
            // pub formal to `&mut T` + `.clone()` at the push site (catalog_push_column).
            && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func);
        let result = param.name != "self"
            // Registry-aware Copy (Vec3, etc.) — not the primitive-only `type_analysis` helper.
            && !self.is_type_copy(&param.type_)
            // P3.331: bare type params (`T`) must stay owned — demoting to `&T` + `.clone()`
            // invents a Clone bound the signature never promised.
            && !crate::analyzer::Analyzer::is_generic_type_param(&param.type_)
            && !matches!(
                &param.type_,
                Type::Reference(_) | Type::MutableReference(_)
            )
            && (!self.param_passed_from_multiple_statements(func.body.as_slice(), &param.name, func)
                || non_self_facade
                // Multi-stmt `apply_patch_put` forwards the same key into several owned
                // store calls — still emit `&Key` so outer forward-ref callers can borrow.
                || multiparam_store_forward_borrow)
            // Nested if/else store forwards still demote (`apply_patch_put` key into
            // `apply_put` / `hot.put_value`); the if-gate keeps single-param mixed
            // owned/borrow forwards owned.
            && (!self.param_used_in_if_with_condition_and_branches(
                func.body.as_slice(),
                &param.name,
            ) || multiparam_store_forward_borrow)
            && (!self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
                || multiparam_store_forward_borrow)
            && (!self.current_fn_mixed_forwarder_params.contains(&param.name)
                || non_self_facade
                || multiparam_store_forward_borrow)
            && (!to_owned_sibling || multiparam_store_forward_borrow || non_self_owned_forward)
            // Multiparam store forwards (`apply_patch_put` → `apply_put`) "store" via
            // owned callee args; still emit `&Key` + clone at those call sites.
            && (!self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                || multiparam_store_forward_borrow)
            && (!self.param_moves_via_struct_literal_init(func.body.as_slice(), &param.name)
                || multiparam_store_forward_borrow)
            && {
                let single_stmt_multi_param_forward = only_as_call_arg
                    && self.count_non_self_params(func) >= 2
                    && func.body.len() == 1
                    && !self.func_is_pure_forwarding_delegate(func)
                    && !self.param_passed_from_multiple_statements(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    );
                // Exclusive non-self owned forward to a local receiver
                // (`latest.has_key(key)` for non-text Key): emit `&T` + clone so
                // outer forward-ref callers can borrow. Text params (`string`) and
                // forwards onto sibling params (`items.push(item)`) keep owned.
                // (non_self_owned_forward computed above — hoisted for `to_owned_sibling` gate.)
                // Single-stmt `merge(remote)` is both facade and multi-param forward; do not
                // borrow when the method consumes an owned non-copy arg. Multi-stmt helpers
                // like `put_value` keep ungated facade borrowing.
                // Mixed owned+borrowed callees (`apply_patch_delete` → owned apply_delete +
                // borrowed HotPart::delete_key) keep owned — do not demote solely because one
                // callee borrows.
                (non_self_facade && !(single_stmt_multi_param_forward && to_owned_method))
                    || (single_stmt_multi_param_forward && !to_owned_method)
                    || non_self_owned_forward
                    || multiparam_store_forward_borrow
                    || (self.param_passed_to_borrowing_callee(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ) && !self.param_passed_via_tryop_to_borrowing_callee(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ) && !to_owned_method
                        && (!self.param_passed_to_self_or_field_receiver_method_arg(
                            func.body.as_slice(),
                            &param.name,
                            func,
                        ) || self.func_is_pure_forwarding_delegate(func)))
            };
        result
    }


    /// True when `param_name` is passed to a method argument that emits owned non-copy
    /// (e.g. `local.merge(remote)` with `merge(other: LwwRegister)`).
    pub(in crate::codegen::rust) fn param_passed_to_owned_non_copy_method_arg(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        body.iter().any(|stmt| {
            self.statement_passes_param_to_owned_non_copy_method_arg(stmt, param_name, func)
        })
    }


    fn statement_passes_param_to_owned_non_copy_method_arg(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_passes_param_to_owned_non_copy_method_arg(expr, param_name, func),
            Statement::Assignment { value, .. } => {
                self.expression_passes_param_to_owned_non_copy_method_arg(value, param_name, func)
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.expression_passes_param_to_owned_non_copy_method_arg(
                    condition, param_name, func,
                ) || then_block.iter().any(|s| {
                    self.statement_passes_param_to_owned_non_copy_method_arg(s, param_name, func)
                }) || else_block.as_ref().is_some_and(|b| {
                    b.iter().any(|s| {
                        self.statement_passes_param_to_owned_non_copy_method_arg(
                            s, param_name, func,
                        )
                    })
                })
            }
            Statement::While { body, .. }
            | Statement::Loop { body, .. }
            | Statement::For { body, .. } => body.iter().any(|s| {
                self.statement_passes_param_to_owned_non_copy_method_arg(s, param_name, func)
            }),
            _ => false,
        }
    }


    fn expression_passes_param_to_owned_non_copy_method_arg(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match expr {
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        && self.method_call_arg_formal_is_owned_non_copy(object, method, i, func)
                    {
                        return true;
                    }
                }
                self.expression_passes_param_to_owned_non_copy_method_arg(object, param_name, func)
                    || arguments.iter().any(|(_, a)| {
                        self.expression_passes_param_to_owned_non_copy_method_arg(
                            a, param_name, func,
                        )
                    })
            }
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                arguments.iter().any(|(_, a)| {
                    self.expression_passes_param_to_owned_non_copy_method_arg(a, param_name, func)
                }) || self.expression_passes_param_to_owned_non_copy_method_arg(
                    function, param_name, func,
                )
            }
            Expression::Binary { left, right, .. } => {
                self.expression_passes_param_to_owned_non_copy_method_arg(left, param_name, func)
                    || self.expression_passes_param_to_owned_non_copy_method_arg(
                        right, param_name, func,
                    )
            }
            Expression::FieldAccess { object, .. }
            | Expression::Unary {
                operand: object, ..
            } => {
                self.expression_passes_param_to_owned_non_copy_method_arg(object, param_name, func)
            }
            Expression::Block { statements, .. } => statements.iter().any(|s| {
                self.statement_passes_param_to_owned_non_copy_method_arg(s, param_name, func)
            }),
            _ => false,
        }
    }


    /// True when `param_name` is forwarded as a call argument from more than one statement.
    pub(in crate::codegen::rust) fn param_passed_from_multiple_statements(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let mut sites = 0usize;
        for stmt in body {
            if self.statement_passes_param_as_call_argument(stmt, param_name, func) {
                sites += 1;
                if sites > 1 {
                    return true;
                }
            }
        }
        false
    }


    /// Single-expression body that forwards all params to one callee (e.g. `self.engine.put(k, v)`).
    pub(in crate::codegen::rust) fn func_is_pure_forwarding_delegate(
        &self,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if func.body.len() != 1 {
            return false;
        }
        let stmt = func.body[0];
        let expr = match stmt {
            Statement::Expression { expr, .. } => expr,
            Statement::Return {
                value: Some(expr), ..
            } => expr,
            _ => return false,
        };
        self.expression_is_pure_forwarding_delegate(expr, func)
    }


    /// Re-derive pure-forwarding from the active function body (prepare flag can stale).
    pub(in crate::codegen::rust) fn refresh_pure_forwarding_delegate_flag(&mut self) {
        // Nested blocks (if arms, loops) temporarily swap `current_function_body` to a
        // single forwarding call — do not treat that as the whole function (put_value if-arm).
        if self.current_function_body != self.full_function_body_snapshot {
            return;
        }
        if self.current_function_body.len() != 1 {
            return;
        }
        let stmt = self.current_function_body[0];
        let expr = match stmt {
            Statement::Expression { expr, .. } => expr,
            Statement::Return {
                value: Some(expr), ..
            } => expr,
            _ => return,
        };
        let pseudo = FunctionDecl {
            name: self
                .current_function_name
                .clone()
                .unwrap_or_else(|| "anon".to_string()),
            is_pub: false,
            is_extern: false,
            type_params: Vec::new(),
            where_clause: Vec::new(),
            decorators: Vec::new(),
            is_async: false,
            parameters: self.current_function_params.clone(),
            return_type: self.current_function_return_type.clone(),
            return_decorators: Vec::new(),
            body: self.current_function_body.clone(),
            parent_type: self.current_struct_name.clone(),
            impl_trait: None,
            doc_comment: None,
        };
        self.current_func_is_pure_forwarding_delegate =
            self.expression_is_pure_forwarding_delegate(expr, &pseudo);
    }


    fn expression_is_pure_forwarding_delegate(
        &self,
        expr: &'ast Expression<'ast>,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let arguments = match expr {
            Expression::MethodCall {
                object, arguments, ..
            } => {
                let receiver_is_self = matches!(object, Expression::Identifier { name, .. } if name == "self")
                    || matches!(
                        object,
                        Expression::FieldAccess {
                            object: obj,
                            ..
                        } if matches!(obj, Expression::Identifier { name, .. } if name == "self")
                    );
                if !receiver_is_self {
                    return false;
                }
                arguments.as_slice()
            }
            Expression::Call { arguments, .. } => arguments.as_slice(),
            _ => return false,
        };
        let non_self: Vec<_> = func
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| p.name.as_str())
            .collect();
        if non_self.is_empty() {
            return !arguments.is_empty()
                && arguments.iter().all(|(_, arg)| {
                    matches!(
                        arg,
                        Expression::FieldAccess { object, .. }
                            if crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(
                                object,
                            )
                    ) || matches!(arg, Expression::Identifier { name, .. } if name == "self")
                });
        }
        let forwarded: Vec<_> = arguments
            .iter()
            .filter_map(|(_, arg)| {
                match arg {
                Expression::Identifier { name, .. } if name != "self" => Some(name.as_str()),
                Expression::FieldAccess { object, .. }
                    if crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(
                        object,
                    ) =>
                {
                    None
                }
                _ => None,
            }
            })
            .collect();
        forwarded.len() == non_self.len() && non_self.iter().all(|n| forwarded.contains(n))
    }
}
