//! Parameters read in an `if` condition: borrow or clone them when a later call needs them.

use super::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// AST-driven fallback: borrow owned forward-ref params in `if` condition call sites.
    pub(crate) fn coerce_forward_ref_params_in_if_condition(
        &self,
        condition: &Expression<'ast>,
        mut cond_str: String,
    ) -> String {
        let body: Vec<_> = self.current_function_body.to_vec();
        for param in &self.current_function_params {
            if param.name == "self" || self.emitted_rust_ref_formals.contains(&param.name) {
                continue;
            }
            // Copy scalars and Copy aggregates (Lsn, …) pass by value at call sites —
            // do not rewrite to `(&param)` in if conditions (regression-060).
            if self.is_type_copy(&param.type_) {
                continue;
            }
            let forward_ref = self.current_fn_forward_ref_if_params.contains(&param.name)
                || self.current_fn_mixed_forwarder_params.contains(&param.name)
                || self.param_used_in_any_if_condition(&body, &param.name);
            if !forward_ref {
                continue;
            }
            if !self.expr_mentions_param_as_call_arg_in_expr(&param.name, condition) {
                continue;
            }
            let if_facade_borrow = self.current_fn_forward_ref_if_params.contains(&param.name)
                && self.param_used_in_if_with_condition_and_branches(&body, &param.name);
            // Owned callee formals (`query: String`) must not become `&query` just
            // because the call sits in an if condition.
            if self.expr_call_expects_owned_formal_for_param(condition, &param.name) {
                continue;
            }
            // Shared-ref callees need explicit `&` in the condition. If-facade forward-ref
            // (param in condition + then/else body) also borrows even when the callee stub
            // is still WJ-owned — sibling methods may not be codegen'd yet (LsmStore::put_value
            // → key_in_latest_base). Blind `policy,` → `&policy,` still blocked unless facade.
            if !self.expr_call_expects_shared_borrow_for_param(condition, &param.name)
                && !if_facade_borrow
            {
                continue;
            }
            let bare = format!("({})", param.name);
            let borrowed = format!("(&{})", param.name);
            if cond_str.contains(&bare) && !cond_str.contains(&borrowed) {
                cond_str = cond_str.replace(&bare, &borrowed);
            }
            let bare_comma = format!("({},", param.name);
            let borrowed_comma = format!("(&{},", param.name);
            if cond_str.contains(&bare_comma) && !cond_str.contains(&borrowed_comma) {
                cond_str = cond_str.replace(&bare_comma, &borrowed_comma);
            }
            // `param.clone()` in the condition is a stale borrow: turn it into `&param`. The one exception is an
            // extern string argument, `string_to_ffi(p.clone())`: that clone is the conversion to an owned
            // FfiString, so it stays (rustc E0308 otherwise). The rewrite lives in `call_site_borrow`, next to its
            // sibling borrow fix-ups.
            cond_str = crate::codegen::rust::call_site_borrow::borrow_stale_param_clones(
                &cond_str,
                &param.name,
            );
        }
        cond_str
    }

    /// When an if-condition passes an owned outer param into an owned callee formal,
    /// clone at the call site so the then-branch can reuse the binding (list_unique / ReBAC).
    pub(crate) fn coerce_owned_params_clone_in_if_condition(
        &self,
        condition: &Expression<'ast>,
        mut cond_str: String,
    ) -> String {
        let body: Vec<_> = self.current_function_body.to_vec();
        for param in &self.current_function_params {
            if param.name == "self" || self.is_type_copy(&param.type_) {
                continue;
            }
            if !self.caller_owned_non_copy_formal(&param.name) {
                continue;
            }
            if !self.expr_mentions_param_as_call_arg_in_expr(&param.name, condition) {
                continue;
            }
            if self.current_fn_forward_ref_if_params.contains(&param.name)
                && self.param_used_in_if_with_condition_and_branches(&body, &param.name)
                && !self.expr_call_expects_owned_formal_for_param(condition, &param.name)
            {
                continue;
            }
            if self.current_fn_mixed_forwarder_params.contains(&param.name)
                && self.expr_mentions_param_as_call_arg_in_expr(&param.name, condition)
                && !self.expr_call_expects_owned_formal_for_param(condition, &param.name)
            {
                continue;
            }
            if !self.expr_call_expects_owned_formal_for_param(condition, &param.name) {
                continue;
            }
            let clone_comma = format!("{}.clone(),", param.name);
            if cond_str.contains(&clone_comma) {
                continue;
            }
            let bare_comma = format!("({},", param.name);
            let cloned_comma = format!("({}.clone(),", param.name);
            if cond_str.contains(&bare_comma) {
                cond_str = cond_str.replace(&bare_comma, &cloned_comma);
            }
            let bare_fn = format!("({}", param.name);
            let cloned_fn = format!("({}.clone()", param.name);
            if cond_str.contains(&bare_fn) && !cond_str.contains(&cloned_fn) {
                cond_str = cond_str.replace(&bare_fn, &cloned_fn);
            }
        }
        cond_str
    }

    /// True when some call/method in `expr` takes `param_name` into an owned formal.
    fn expr_call_expects_owned_formal_for_param(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let func_name = match &**function {
                    Expression::Identifier { name, .. } => Some(name.as_str()),
                    Expression::FieldAccess { field, .. } => Some(field.as_str()),
                    _ => None,
                };
                if let Some(fname) = func_name {
                    let simple = fname.rsplit("::").next().unwrap_or(fname);
                    let sig =
                        crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature(
                            [
                                self.signature_registry.get_signature(fname).cloned(),
                                self.signature_registry.get_signature(simple).cloned(),
                                self.global_signature_registry
                                    .as_ref()
                                    .and_then(|g| g.get_signature(fname).cloned()),
                                self.global_signature_registry
                                    .as_ref()
                                    .and_then(|g| g.get_signature(simple).cloned()),
                            ],
                        );
                    if let Some(sig) = sig.as_ref() {
                        for (i, (_, arg)) in arguments.iter().enumerate() {
                            if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                            {
                                let refreshed = self
                                    .refresh_call_site_signature_for_arg(
                                        Some(sig.clone()),
                                        fname,
                                        i,
                                    )
                                    .unwrap_or_else(|| sig.clone());
                                let pidx = refreshed.arg_param_index(i);
                                if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                                    &refreshed, pidx,
                                ) {
                                    continue;
                                }
                                if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                &refreshed, pidx,
                            ) || crate::codegen::rust::signature_promotion::bare_formal_is_vec_or_map(
                                &refreshed, pidx,
                            ) || self.preregistered_free_call_arg_emits_owned(fname, i)
                            || crate::ir::signature_bridge::call_site_expects_owned_pass(
                                &refreshed, pidx,
                            ) {
                                return true;
                            }
                            }
                        }
                    }
                }
                arguments
                    .iter()
                    .any(|(_, arg)| self.expr_call_expects_owned_formal_for_param(arg, param_name))
                    || self.expr_call_expects_owned_formal_for_param(function, param_name)
            }
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                let recv_ty = self.infer_expression_type(object).and_then(|t| match t {
                    Type::Custom(name) => Some(name),
                    Type::Reference(inner) | Type::MutableReference(inner) => match *inner {
                        Type::Custom(name) => Some(name),
                        _ => None,
                    },
                    _ => None,
                });
                if let Some(rt) = recv_ty.as_deref() {
                    if let Some(sig) =
                        self.resolve_method_function_signature(rt, method, arguments.len())
                    {
                        for (i, (_, arg)) in arguments.iter().enumerate() {
                            if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                            {
                                let pidx = sig.arg_param_index(i);
                                if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                                    &sig, pidx,
                                ) {
                                    continue;
                                }
                                if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                    &sig, pidx,
                                ) || crate::ir::signature_bridge::call_site_expects_owned_pass(
                                    &sig, pidx,
                                ) {
                                    return true;
                                }
                            }
                        }
                    }
                }
                arguments
                    .iter()
                    .any(|(_, arg)| self.expr_call_expects_owned_formal_for_param(arg, param_name))
                    || self.expr_call_expects_owned_formal_for_param(object, param_name)
            }
            Expression::Binary { left, right, .. } => {
                self.expr_call_expects_owned_formal_for_param(left, param_name)
                    || self.expr_call_expects_owned_formal_for_param(right, param_name)
            }
            Expression::Unary { operand, .. } => {
                self.expr_call_expects_owned_formal_for_param(operand, param_name)
            }
            Expression::FieldAccess { object, .. } => {
                self.expr_call_expects_owned_formal_for_param(object, param_name)
            }
            _ => false,
        }
    }

    /// True when some call/method in `expr` takes `param_name` into a shared-ref formal.
    fn expr_call_expects_shared_borrow_for_param(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let func_name = match &**function {
                    Expression::Identifier { name, .. } => Some(name.as_str()),
                    Expression::FieldAccess { field, .. } => Some(field.as_str()),
                    _ => None,
                };
                if let Some(fname) = func_name {
                    let simple = fname.rsplit("::").next().unwrap_or(fname);
                    let sig =
                        crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature(
                            [
                                self.signature_registry.get_signature(fname).cloned(),
                                self.signature_registry.get_signature(simple).cloned(),
                                self.global_signature_registry
                                    .as_ref()
                                    .and_then(|g| g.get_signature(fname).cloned()),
                                self.global_signature_registry
                                    .as_ref()
                                    .and_then(|g| g.get_signature(simple).cloned()),
                            ],
                        );
                    if let Some(sig) = sig.as_ref() {
                        for (i, (_, arg)) in arguments.iter().enumerate() {
                            if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                            {
                                let pidx = sig.arg_param_index(i);
                                if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                                    sig, pidx,
                                ) || crate::ir::signature_bridge::call_site_expects_shared_borrow(
                                    sig, pidx,
                                ) {
                                    return true;
                                }
                            }
                        }
                    }
                }
                arguments
                    .iter()
                    .any(|(_, arg)| self.expr_call_expects_shared_borrow_for_param(arg, param_name))
                    || self.expr_call_expects_shared_borrow_for_param(function, param_name)
            }
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                let recv_ty = self.infer_expression_type(object).and_then(|t| match t {
                    Type::Custom(name) => Some(name),
                    Type::Reference(inner) | Type::MutableReference(inner) => match *inner {
                        Type::Custom(name) => Some(name),
                        _ => None,
                    },
                    _ => None,
                });
                if let Some(rt) = recv_ty.as_deref() {
                    if let Some(sig) =
                        self.resolve_method_function_signature(rt, method, arguments.len())
                    {
                        for (i, (_, arg)) in arguments.iter().enumerate() {
                            if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                            {
                                let pidx = sig.arg_param_index(i);
                                if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                                    &sig, pidx,
                                ) || crate::ir::signature_bridge::call_site_expects_shared_borrow(
                                    &sig, pidx,
                                ) {
                                    return true;
                                }
                            }
                        }
                    }
                }
                arguments
                    .iter()
                    .any(|(_, arg)| self.expr_call_expects_shared_borrow_for_param(arg, param_name))
                    || self.expr_call_expects_shared_borrow_for_param(object, param_name)
            }
            Expression::Binary { left, right, .. } => {
                self.expr_call_expects_shared_borrow_for_param(left, param_name)
                    || self.expr_call_expects_shared_borrow_for_param(right, param_name)
            }
            Expression::Unary { operand, .. } => {
                self.expr_call_expects_shared_borrow_for_param(operand, param_name)
            }
            Expression::FieldAccess { object, .. } => {
                self.expr_call_expects_shared_borrow_for_param(object, param_name)
            }
            _ => false,
        }
    }

    fn expr_mentions_param_as_call_arg_in_expr(
        &self,
        param_name: &str,
        expr: &Expression<'ast>,
    ) -> bool {
        match expr {
            Expression::Identifier { name, .. } => name == param_name,
            Expression::Call { arguments, .. } | Expression::MethodCall { arguments, .. } => {
                arguments.iter().any(|(_, arg)| {
                    matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        || self.expr_mentions_param_as_call_arg_in_expr(param_name, arg)
                })
            }
            Expression::Binary { left, right, .. } => {
                self.expr_mentions_param_as_call_arg_in_expr(param_name, left)
                    || self.expr_mentions_param_as_call_arg_in_expr(param_name, right)
            }
            Expression::Unary { operand, .. } => {
                self.expr_mentions_param_as_call_arg_in_expr(param_name, operand)
            }
            Expression::FieldAccess { object, .. } => {
                self.expr_mentions_param_as_call_arg_in_expr(param_name, object)
            }
            _ => false,
        }
    }

    pub(crate) fn param_used_in_any_if_condition(
        &self,
        body: &[&'ast crate::parser::Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter().any(|stmt| match stmt {
            crate::parser::Statement::If { condition, .. } => {
                self.expr_mentions_param_name_in_if_scan(param_name, condition)
            }
            crate::parser::Statement::If {
                then_block,
                else_block,
                ..
            } => {
                self.param_used_in_any_if_condition(then_block.as_slice(), param_name)
                    || else_block.as_ref().is_some_and(|block| {
                        self.param_used_in_any_if_condition(block.as_slice(), param_name)
                    })
            }
            crate::parser::Statement::While { body, .. }
            | crate::parser::Statement::Loop { body, .. } => {
                self.param_used_in_any_if_condition(body.as_slice(), param_name)
            }
            crate::parser::Statement::For { body, .. } => {
                self.param_used_in_any_if_condition(body.as_slice(), param_name)
            }
            _ => false,
        })
    }

    fn expr_mentions_param_name_in_if_scan(
        &self,
        param_name: &str,
        expr: &Expression<'ast>,
    ) -> bool {
        match expr {
            Expression::Identifier { name, .. } => name == param_name,
            Expression::FieldAccess { object, .. } => {
                self.expr_mentions_param_name_in_if_scan(param_name, object)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expr_mentions_param_name_in_if_scan(param_name, function)
                    || arguments
                        .iter()
                        .any(|(_, arg)| self.expr_mentions_param_name_in_if_scan(param_name, arg))
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expr_mentions_param_name_in_if_scan(param_name, object)
                    || arguments
                        .iter()
                        .any(|(_, arg)| self.expr_mentions_param_name_in_if_scan(param_name, arg))
            }
            Expression::Binary { left, right, .. } => {
                self.expr_mentions_param_name_in_if_scan(param_name, left)
                    || self.expr_mentions_param_name_in_if_scan(param_name, right)
            }
            Expression::Unary { operand, .. } => {
                self.expr_mentions_param_name_in_if_scan(param_name, operand)
            }
            _ => false,
        }
    }
}
