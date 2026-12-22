//! Callees with string-ref formals, slice search of string elements and emitted owned or borrowed text callees.

use crate::codegen::rust::type_analysis;
use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// True when `param_name` is forwarded to a callee whose resolved signature emits `&String`.
    pub(in crate::codegen::rust) fn param_passed_to_string_ref_formal_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        body.iter().any(|stmt| {
            self.statement_passes_param_to_string_ref_formal_callee(stmt, param_name, func)
        })
    }


    fn statement_passes_param_to_string_ref_formal_callee(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_passes_param_to_string_ref_formal_callee(expr, param_name, func),
            Statement::Return { .. } => false,
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_param_to_string_ref_formal_callee(
                    condition, param_name, func,
                ) || self.param_passed_to_string_ref_formal_callee(
                    then_block.as_slice(),
                    param_name,
                    func,
                ) || else_block.as_ref().is_some_and(|b| {
                    self.param_passed_to_string_ref_formal_callee(b.as_slice(), param_name, func)
                })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_param_to_string_ref_formal_callee(
                    condition, param_name, func,
                ) || self.param_passed_to_string_ref_formal_callee(
                    body.as_slice(),
                    param_name,
                    func,
                )
            }
            Statement::Loop { body, .. } => {
                self.param_passed_to_string_ref_formal_callee(body.as_slice(), param_name, func)
            }
            Statement::For { body, .. } => {
                self.param_passed_to_string_ref_formal_callee(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_passes_param_to_string_ref_formal_callee(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_param_to_string_ref_formal_callee(
                            arm.body, param_name, func,
                        )
                    })
            }
            Statement::Defer { statement, .. } => {
                self.statement_passes_param_to_string_ref_formal_callee(statement, param_name, func)
            }
            _ => false,
        }
    }


    fn expression_passes_param_to_string_ref_formal_callee(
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
                        && self.callee_arg_expects_string_ref_formal(object, method, i, func)
                    {
                        return true;
                    }
                }
                self.expression_passes_param_to_string_ref_formal_callee(object, param_name, func)
                    || arguments.iter().any(|(_, a)| {
                        self.expression_passes_param_to_string_ref_formal_callee(
                            a, param_name, func,
                        )
                    })
            }
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                self.expression_passes_param_to_string_ref_formal_callee(function, param_name, func)
                    || arguments.iter().any(|(_, a)| {
                        self.expression_passes_param_to_string_ref_formal_callee(
                            a, param_name, func,
                        )
                    })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_passes_param_to_string_ref_formal_callee(left, param_name, func)
                    || self.expression_passes_param_to_string_ref_formal_callee(
                        right, param_name, func,
                    )
            }
            Expression::Unary { operand, .. }
            | Expression::FieldAccess {
                object: operand, ..
            }
            | Expression::TryOp { expr: operand, .. }
            | Expression::Await { expr: operand, .. }
            | Expression::Cast { expr: operand, .. } => {
                self.expression_passes_param_to_string_ref_formal_callee(operand, param_name, func)
            }
            Expression::Block { statements, .. } => self.param_passed_to_string_ref_formal_callee(
                statements.as_slice(),
                param_name,
                func,
            ),
            _ => false,
        }
    }


    fn callee_arg_expects_string_ref_formal(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // P3.524: `strings.substring` / `strings.len` are AsRef<&str> runtime APIs.
        // Treating them as `&String` formals forced adapter `find_char(text)` to stay
        // `&String` when the call appeared in an `if` condition (Let bindings were
        // not scanned), while `split_header_line(line: &str)` passed `line` (E0308).
        if let Expression::Identifier { name, .. } = object {
            if crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(name)
                || crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(name)
            {
                let _ = (method, arg_index, func);
                return false;
            }
        }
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
            if self
                .lookup_method_signature(&rt, method)
                .and_then(|ms| ms.string_ref_string_formal_params.as_ref())
                .and_then(|flags| flags.get(arg_index))
                .copied()
                .unwrap_or(false)
            {
                return true;
            }
        }
        let Some(sig) = self.method_call_signature_for_arg(object, method, arg_index, func) else {
            if let Some(global) = self.global_signature_registry.as_ref() {
                if crate::codegen::rust::call_signature_resolution::global_trait_owned_plain_string_arg(
                    global, method, arg_index,
                ) {
                    return false;
                }
            }
            return false;
        };
        let pidx = sig.arg_param_index(arg_index);
        if self.method_call_callee_emits_owned_arg(object, method, arg_index, func) {
            return false;
        }
        // Runtime AsRef/`&str` haystacks must not force wrapper formals to `&String`.
        let is_str_ref = sig
            .param_types
            .get(pidx)
            .is_some_and(crate::ir::formal_predicates::param_is_rust_str_ref);
        let emits_shared_ref_not_string = sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|f| f.get(pidx))
            .copied()
            .unwrap_or(false)
            && !sig
                .param_types
                .get(pidx)
                .is_some_and(crate::ir::formal_predicates::param_is_rust_string_ref);
        if is_str_ref || emits_shared_ref_not_string {
            return false;
        }
        sig.param_types.get(pidx).is_some_and(|ty| {
            matches!(ty, Type::Reference(inner) if {
                matches!(&**inner, Type::String)
                    || matches!(&**inner, Type::Custom(n) if n == "string" || n == "String")
            })
        }) && matches!(
            sig.param_ownership.get(pidx),
            Some(crate::analyzer::OwnershipMode::Borrowed)
        )
    }


    /// `Vec<string>.contains(param)` / `binary_search(param)` no longer force a `&String` formal: the search is lowered
    /// to an element comparison that accepts `&str`, so string formals keep the `&str` form callers can pass.
    pub(in crate::codegen::rust) fn param_passed_to_slice_search_string_elem(
        &self,
        _body: &[&'ast Statement<'ast>],
        _param_name: &str,
        _func: &FunctionDecl<'ast>,
    ) -> bool {
        false
    }


    pub(in crate::codegen::rust) fn type_is_string_element_vec(&self, ty: &Type) -> bool {
        crate::codegen::rust::type_classification_utilities::type_is_string_element_vec(ty)
    }


    /// True when the body only forwards `param_name` to callees that emit owned non-Copy formals.
    pub(in crate::codegen::rust) fn param_only_forwards_to_emitted_owned_callees(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_only_used_as_call_argument(body, param_name, func) {
            return false;
        }
        let mut saw_site = false;
        let mut all_emitted_owned = true;
        let mut visit = |sig: &crate::analyzer::FunctionSignature, arg_index: usize| {
            saw_site = true;
            let pidx = sig.arg_param_index(arg_index);
            let forwarding = sig
                .forwarding_borrow_params
                .as_ref()
                .and_then(|flags| flags.get(pidx))
                .copied()
                .unwrap_or(false);
            // Readonly string callees (`find_index(key: &str)`) are not owned forwards.
            let callee_is_readonly_text = sig.param_types.get(pidx).is_some_and(|t| {
                crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                    || matches!(t, Type::Reference(inner) if crate::codegen::rust::types::is_windjammer_text_type(inner))
            }) || matches!(
                sig.param_ownership.get(pidx),
                Some(crate::analyzer::OwnershipMode::Borrowed)
            ) && sig.formal_param_type(pidx).is_some_and(|t| {
                crate::codegen::rust::types::is_windjammer_text_type(t)
            });
            let trait_owned_string = if callee_is_readonly_text {
                false
            } else {
                crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
                    sig, pidx,
                )
            };
            let callee_keeps_wj_owned = sig.formal_param_type(pidx).is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && !type_analysis::is_copy_type(t)
            }) && matches!(
                sig.param_ownership.get(pidx),
                Some(crate::analyzer::OwnershipMode::Owned)
            );
            let emitted_owned = trait_owned_string
                || crate::codegen::rust::signature_promotion::wj_registry_bare_owned_formal_slot(
                    sig, pidx,
                )
                || ((callee_keeps_wj_owned
                    || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        sig, pidx,
                    )
                    || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                        sig, pidx,
                    )
                    || crate::codegen::rust::signature_promotion::bare_formal_is_vec_or_map(
                        sig, pidx,
                    ))
                    && !crate::ir::signature_bridge::call_site_expects_shared_borrow(sig, pidx));
            // AST bare owned only when emission metadata does not already record a Rust ref
            // (take/restore callees keep `emitted_rust_ref_params=true`).
            // Extern FFI: AST bare owned beats stale bare-pass Borrowed/`Reference` wraps.
            let emitted_owned = emitted_owned
                || (self.free_function_ast_arg_is_owned_wj_formal(&sig.name, arg_index)
                    && (sig.is_extern
                        || (!crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            sig, pidx,
                        ) && sig
                            .emitted_rust_ref_params
                            .as_ref()
                            .and_then(|flags| flags.get(pidx))
                            .copied()
                            != Some(true))))
                || self
                    .preregistered_free_function_emitted_params
                    .get(sig.name.rsplit("::").next().unwrap_or(&sig.name))
                    .and_then(|formals| formals.get(pidx))
                    .is_some_and(|s| s.contains(": Vec<") && !s.contains(": &Vec<"));
            if forwarding && !emitted_owned {
                all_emitted_owned = false;
            }
            if !emitted_owned {
                all_emitted_owned = false;
            } else if self.preregistered_free_call_arg_emits_owned(&sig.name, arg_index) {
                // Preregistered owned emission beats stale analyzer Borrowed on same-file callees.
            } else if self.preregistered_free_call_arg_expects_borrow(&sig.name, arg_index) {
                all_emitted_owned = false;
            }
        };
        self.for_each_param_call_argument_site(body, param_name, func, &mut visit);
        if saw_site {
            return all_emitted_owned;
        }
        // Registry miss: AST-owned / preregistered same-file callees still count
        // (extern FFI often absent from the registry during multipass).
        let mut saw_ast_owned = false;
        for stmt in body {
            let expr = match stmt {
                Statement::Expression { expr, .. } => Some(expr),
                Statement::Return {
                    value: Some(expr), ..
                } => Some(expr),
                _ => None,
            };
            let Some(expr) = expr else { continue };
            let Expression::Call {
                function,
                arguments,
                ..
            } = expr
            else {
                continue;
            };
            let Expression::Identifier { name: callee, .. } = &**function else {
                continue;
            };
            for (arg_index, (_, arg)) in arguments.iter().enumerate() {
                if !matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                    continue;
                }
                if self.preregistered_free_call_arg_expects_borrow(callee, arg_index) {
                    return false;
                }
                if self.free_function_ast_arg_is_owned_wj_formal(callee, arg_index)
                    || self.preregistered_free_call_arg_emits_owned(callee, arg_index)
                {
                    saw_ast_owned = true;
                }
            }
        }
        saw_ast_owned
    }


    /// True when the body only forwards `param_name` to callees that take borrowed text (`&str`).
    pub(in crate::codegen::rust) fn param_only_forwards_to_borrowed_text_callees(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_only_used_as_call_argument(body, param_name, func) {
            return false;
        }
        // P3.587: emitted-owned String contracts beat stale Borrowed / shared-ref
        // metadata (`App::handle` → `inner(origin: String)` while registry still
        // reports `call_site_needs_shared_ref`). Without this, keep-owned + pub
        // API guards demote outer formals to `&str` while call sites emit
        // `String::new()` (E0308).
        if self.param_only_forwards_to_emitted_owned_callees(body, param_name, func) {
            return false;
        }
        let mut saw_site = false;
        let mut all_borrowed_text = true;
        let mut visit = |sig: &crate::analyzer::FunctionSignature, arg_index: usize| {
            saw_site = true;
            let pidx = sig.arg_param_index(arg_index);
            let readonly_text = self.signature_param_expects_borrow(sig, arg_index)
                || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, pidx)
                || sig.param_types.get(pidx).is_some_and(|t| {
                    crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                        || matches!(t, Type::Reference(inner) if crate::codegen::rust::types::is_windjammer_text_type(inner))
                })
                || (matches!(
                    sig.param_ownership.get(pidx),
                    Some(crate::analyzer::OwnershipMode::Borrowed)
                ) && sig.formal_param_type(pidx).is_some_and(|t| {
                    crate::codegen::rust::types::is_windjammer_text_type(t)
                }));
            if !readonly_text {
                all_borrowed_text = false;
            }
        };
        self.for_each_param_call_argument_site(body, param_name, func, &mut visit);
        saw_site && all_borrowed_text
    }
}
