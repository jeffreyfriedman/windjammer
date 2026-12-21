//! A parameter forwarded as a call argument: borrowing callees, try-op calls, collection-key callees and direct method args.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// True when the body forwards `param_name` to a borrowing callee and also reads
    /// the param afterward (forward-ref pattern: keep owned formal, borrow at call site).
    pub(in crate::codegen::rust) fn param_has_forward_ref_keep_owned(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if self.param_used_in_if_with_condition_and_branches(body, param_name) {
            return true;
        }
        if !self.param_used_as_read_operand(body, param_name) {
            return false;
        }
        if self.param_passes_to_wj_owned_sibling_call(body, param_name, func) {
            return false;
        }
        // Pure delegation (only forwarded as call args) keeps borrowed formals.
        if self.param_only_used_as_call_argument(body, param_name, func) {
            return false;
        }
        self.param_passed_to_borrowing_callee(body, param_name, func)
            || self.param_passed_as_call_argument(body, param_name, func)
    }


    /// True when `param_name` is passed as a direct argument to any call or method.
    pub(in crate::codegen::rust) fn param_passed_as_call_argument(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_param_as_call_argument(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    pub(super) fn statement_passes_param_as_call_argument(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. } => {
                // Bare `path` as a statement expression is not a call argument.
                if matches!(expr, Expression::Identifier { name, .. } if name == param_name) {
                    return false;
                }
                self.expression_passes_param_as_call_argument(expr, param_name, func)
            }
            Statement::Let {
                pattern,
                value,
                else_block,
                ..
            } => {
                // Discard bindings (`let _ = path` / `let _ = (path, x)`) mention the
                // param without passing it to a callee — do not treat as call-arg use.
                // Only nested Call/MethodCall nodes inside the discard value count.
                let from_value = if Self::is_discarding_let_pattern(pattern) {
                    self.expression_has_nested_call_passing_param(value, param_name, func)
                } else {
                    self.expression_passes_param_as_call_argument(value, param_name, func)
                };
                from_value
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_as_call_argument(b.as_slice(), param_name, func)
                    })
            }
            Statement::Assignment { value, .. } => {
                self.expression_passes_param_as_call_argument(value, param_name, func)
            }
            Statement::Return { value, .. } => value.is_some_and(|v| {
                self.expression_passes_param_as_call_argument(v, param_name, func)
            }),
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_param_as_call_argument(condition, param_name, func)
                    || self.param_passed_as_call_argument(then_block.as_slice(), param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_as_call_argument(b.as_slice(), param_name, func)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_param_as_call_argument(condition, param_name, func)
                    || self.param_passed_as_call_argument(body.as_slice(), param_name, func)
            }
            Statement::For { body, iterable, .. } => {
                // `for x in items` is iteration, not a call-argument use of `items`.
                // Only nested Call/MethodCall nodes inside the iterable count.
                self.expression_has_nested_call_passing_param(iterable, param_name, func)
                    || self.param_passed_as_call_argument(body.as_slice(), param_name, func)
            }
            Statement::Loop { body, .. } => {
                self.param_passed_as_call_argument(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_passes_param_as_call_argument(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_param_as_call_argument(arm.body, param_name, func)
                    })
            }
            Statement::Defer { statement, .. } => {
                self.statement_passes_param_as_call_argument(statement, param_name, func)
            }
            _ => false,
        }
    }


    /// True when `expr` contains a Call/MethodCall that receives `param_name` as an argument.
    /// Unlike [`expression_passes_param_as_call_argument`], bare identifiers and tuples that
    /// merely mention the param (e.g. discard bindings) return false.
    fn expression_has_nested_call_passing_param(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                arguments.iter().any(|(_, arg)| {
                    self.expression_passes_param_as_call_argument(arg, param_name, func)
                }) || self.expression_has_nested_call_passing_param(function, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_has_nested_call_passing_param(arg, param_name, func)
                    })
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                arguments.iter().any(|(_, arg)| {
                    self.expression_passes_param_as_call_argument(arg, param_name, func)
                }) || self.expression_has_nested_call_passing_param(object, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_has_nested_call_passing_param(arg, param_name, func)
                    })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_has_nested_call_passing_param(left, param_name, func)
                    || self.expression_has_nested_call_passing_param(right, param_name, func)
            }
            Expression::Unary { operand, .. } => {
                self.expression_has_nested_call_passing_param(operand, param_name, func)
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_has_nested_call_passing_param(object, param_name, func)
            }
            Expression::Index { object, index, .. } => {
                self.expression_has_nested_call_passing_param(object, param_name, func)
                    || self.expression_has_nested_call_passing_param(index, param_name, func)
            }
            Expression::Tuple { elements, .. } => elements
                .iter()
                .any(|e| self.expression_has_nested_call_passing_param(e, param_name, func)),
            Expression::StructLiteral { fields, .. } => fields
                .iter()
                .any(|(_, v)| self.expression_has_nested_call_passing_param(v, param_name, func)),
            Expression::Block { statements, .. } => {
                self.param_passed_as_call_argument(statements.as_slice(), param_name, func)
            }
            _ => false,
        }
    }


    fn expression_passes_param_as_call_argument(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match expr {
            // Bare identifiers are not call arguments; Call/MethodCall arms detect
            // params inside argument expressions. Returning true here made every
            // comparison (`item == id`) look like a call-arg use and forced Owned
            // formals via `param_has_forward_ref_keep_owned` (Inventory::has).
            Expression::Identifier { .. } => false,
            Expression::MethodCall {
                object, arguments, ..
            } => {
                arguments.iter().any(|(_, arg)| {
                    Self::expr_is_param_or_string_add_lhs(arg, param_name)
                        || self.expression_passes_param_as_call_argument(arg, param_name, func)
                }) || self.expression_passes_param_as_call_argument(object, param_name, func)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                if let Expression::Identifier { name, .. } = &**function {
                    // `format("…", name)` in .wj parses as Call, not MacroInvocation — same
                    // borrow-only contract as `format!` (temp_path / regression-048).
                    if Self::callee_name_is_borrow_only_formatting(name) {
                        return false;
                    }
                }
                arguments.iter().any(|(_, arg)| {
                    Self::expr_is_param_or_string_add_lhs(arg, param_name)
                        || self.expression_passes_param_as_call_argument(arg, param_name, func)
                }) || self.expression_passes_param_as_call_argument(function, param_name, func)
            }
            Expression::StructLiteral { fields, .. } => fields
                .iter()
                .any(|(_, v)| self.expression_passes_param_as_call_argument(v, param_name, func)),
            Expression::Tuple { elements, .. } => elements
                .iter()
                .any(|e| self.expression_passes_param_as_call_argument(e, param_name, func)),
            Expression::Binary { left, right, .. } => {
                self.expression_passes_param_as_call_argument(left, param_name, func)
                    || self.expression_passes_param_as_call_argument(right, param_name, func)
            }
            Expression::Unary { operand, .. } | Expression::Cast { expr: operand, .. } => {
                self.expression_passes_param_as_call_argument(operand, param_name, func)
            }
            // Field reads / indexing are not call-argument uses of the root binding.
            Expression::FieldAccess { object, .. } => {
                self.expression_has_nested_call_passing_param(object, param_name, func)
            }
            Expression::Index { object, index, .. } => {
                self.expression_has_nested_call_passing_param(object, param_name, func)
                    || self.expression_has_nested_call_passing_param(index, param_name, func)
            }
            Expression::Block { statements, .. } => {
                self.param_passed_as_call_argument(statements.as_slice(), param_name, func)
            }
            Expression::MacroInvocation { name, args, .. } => {
                // Formatting macros only borrow — not owned callee forwards (regression-048).
                let borrows_only = matches!(
                    name.as_str(),
                    "format"
                        | "println"
                        | "print"
                        | "eprintln"
                        | "eprint"
                        | "write"
                        | "writeln"
                        | "panic"
                        | "debug"
                        | "info"
                        | "warn"
                        | "error"
                        | "trace"
                        | "log"
                );
                if borrows_only {
                    false
                } else {
                    args.iter().any(|arg| {
                        self.expression_passes_param_as_call_argument(arg, param_name, func)
                    })
                }
            }
            _ => false,
        }
    }


    /// True when the body forwards `param_name` to a method that already expects `&mut T`.
    pub(in crate::codegen::rust) fn param_passed_to_mut_borrowing_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_param_to_mut_borrowing_callee(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    /// True when the body forwards `param_name` to a method that already expects a borrow.
    pub(in crate::codegen::rust) fn param_passed_to_borrowing_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_param_to_borrowing_callee(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    /// True when every resolved call-site formal for `param_name` expects a shared borrow.
    /// Unlike `param_only_forwards_to_registry_borrow_callees`, extra readonly uses
    /// (`.trim()`, interpolation) are allowed — so `strings::len` + Display reads can demote.
    pub(in crate::codegen::rust) fn param_call_sites_expect_borrow(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // P3.587: emitted-owned contracts (`App::inner(origin: String)`) beat stale
        // shared-ref metadata that would otherwise report every site as borrow.
        if self.param_only_forwards_to_emitted_owned_callees(body, param_name, func) {
            return false;
        }
        let mut sites = 0usize;
        let mut borrow_sites = 0usize;
        self.for_each_param_call_argument_site(body, param_name, func, &mut |sig, arg_index| {
            sites += 1;
            let pidx = sig.arg_param_index(arg_index);
            if self.signature_param_expects_borrow(sig, arg_index)
                || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, pidx)
            {
                borrow_sites += 1;
            }
        });
        sites > 0 && borrow_sites == sites
    }


    /// True when every call-site forward of `param_name` targets a callee formal that
    /// already converged to shared borrow in the signature registry (post-preregister).
    pub(in crate::codegen::rust) fn param_only_forwards_to_registry_borrow_callees(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_only_used_as_call_argument(body, param_name, func) {
            return false;
        }
        let mut registry_sites = 0usize;
        let mut registry_borrow_sites = 0usize;
        self.for_each_param_call_argument_site(body, param_name, func, &mut |sig, arg_index| {
            registry_sites += 1;
            let pidx = sig.arg_param_index(arg_index);
            if self.signature_param_expects_borrow(sig, arg_index)
                || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, pidx)
            {
                registry_borrow_sites += 1;
            }
        });
        if registry_sites > 0 && registry_borrow_sites == registry_sites {
            return true;
        }
        // Preregistered emitted formals (same-file `wrapper` → `process`) when registry
        // lookup is not yet visible to `resolve_free_call_signature`.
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
            let Some(formals) = self
                .preregistered_free_function_emitted_params
                .get(callee.as_str())
            else {
                continue;
            };
            for (arg_index, (_, arg)) in arguments.iter().enumerate() {
                if !matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                    continue;
                }
                let shared = formals.get(arg_index).is_some_and(|s| {
                    (s.contains(": &") || s.contains(": &'a "))
                        && !s.contains(": &mut ")
                        && !s.contains(": &'a mut ")
                });
                if shared {
                    return true;
                }
            }
        }
        false
    }


    /// True when `param_name` is a call/method argument inside `callee(arg)?`.
    /// TryOp call sites consume the owned actual — keep the outer formal owned (TDD tryop).
    pub(in crate::codegen::rust) fn param_passed_via_tryop_to_borrowing_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_param_via_tryop_call(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    fn statement_passes_param_via_tryop_call(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_passes_param_via_tryop_call(expr, param_name, func),
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_passes_param_via_tryop_call(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_via_tryop_to_borrowing_callee(
                            b.as_slice(),
                            param_name,
                            func,
                        )
                    })
            }
            Statement::If {
                then_block,
                else_block,
                ..
            } => {
                self.param_passed_via_tryop_to_borrowing_callee(
                    then_block.as_slice(),
                    param_name,
                    func,
                ) || else_block.as_ref().is_some_and(|b| {
                    self.param_passed_via_tryop_to_borrowing_callee(b.as_slice(), param_name, func)
                })
            }
            _ => false,
        }
    }


    fn expression_passes_param_via_tryop_call(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match expr {
            Expression::TryOp { expr: operand, .. } => {
                self.expression_forwards_param_as_direct_call_arg(operand, param_name)
            }
            Expression::Block { statements, .. } => statements
                .iter()
                .any(|s| self.statement_passes_param_via_tryop_call(s, param_name, func)),
            _ => false,
        }
    }


    fn expression_forwards_param_as_direct_call_arg(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::Call { arguments, .. } | Expression::MethodCall { arguments, .. } => {
                arguments.iter().any(|(_, arg)| {
                    matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        || Self::expr_is_field_or_index_of_param(arg, param_name)
                })
            }
            _ => false,
        }
    }


    /// True when every direct method-arg use of `param_name` is a map/set key lookup.
    pub(in crate::codegen::rust) fn param_only_forwarded_to_collection_key_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        self.param_only_forwarded_to_key_callee(body, param_name, func, true)
    }


    pub(in crate::codegen::rust) fn param_only_forwarded_to_map_key_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        self.param_only_forwarded_to_key_callee(body, param_name, func, false)
    }


    fn param_only_forwarded_to_key_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
        include_set_lookup: bool,
    ) -> bool {
        let mut key_uses = 0usize;
        let mut other_direct_uses = 0usize;
        self.collect_param_direct_method_arg_uses(
            body,
            param_name,
            func,
            &mut |object, method, arg_index| {
                if self.method_arg_is_key_method(
                    object,
                    method,
                    arg_index,
                    func,
                    include_set_lookup,
                ) {
                    key_uses += 1;
                } else {
                    other_direct_uses += 1;
                }
            },
        );
        key_uses > 0 && other_direct_uses == 0
    }


    /// dogfood: module helpers on qualified `std::collections::HashMap` keep owned `String` keys.
    pub(in crate::codegen::rust) fn param_only_forwarded_to_qualified_collection_key_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        self.param_only_forwarded_to_qualified_key_callee(body, param_name, func, true)
    }


    fn param_only_forwarded_to_qualified_key_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
        include_set_lookup: bool,
    ) -> bool {
        if func.parent_type.is_some() {
            return false;
        }
        let mut key_uses = 0usize;
        let mut other_direct_uses = 0usize;
        self.collect_param_direct_method_arg_uses(
            body,
            param_name,
            func,
            &mut |object, method, arg_index| {
                if self.method_arg_is_qualified_key(
                    object,
                    method,
                    arg_index,
                    func,
                    include_set_lookup,
                ) {
                    key_uses += 1;
                } else {
                    other_direct_uses += 1;
                }
            },
        );
        key_uses > 0 && other_direct_uses == 0
    }


    fn receiver_param_type_from_expr<'b>(
        &self,
        object: &'ast Expression<'ast>,
        func: &'b FunctionDecl<'ast>,
    ) -> Option<&'b Type> {
        if let Expression::Identifier { name, .. } = object {
            func.parameters
                .iter()
                .find(|p| p.name == *name)
                .map(|p| &p.type_)
        } else {
            None
        }
    }


    fn collect_param_direct_method_arg_uses<F>(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
        visitor: &mut F,
    ) where
        F: FnMut(&Expression<'ast>, &str, usize),
    {
        for stmt in body {
            self.statement_collect_param_direct_method_arg_uses(stmt, param_name, func, visitor);
        }
    }


    fn statement_collect_param_direct_method_arg_uses<F>(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        visitor: &mut F,
    ) where
        F: FnMut(&Expression<'ast>, &str, usize),
    {
        match stmt {
            Statement::Expression { expr, .. } => {
                self.expression_collect_param_direct_method_arg_uses(
                    expr, param_name, func, visitor,
                );
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_collect_param_direct_method_arg_uses(
                    value, param_name, func, visitor,
                );
                if let Some(b) = else_block {
                    self.collect_param_direct_method_arg_uses(
                        b.as_slice(),
                        param_name,
                        func,
                        visitor,
                    );
                }
            }
            Statement::Assignment { value, .. } => {
                self.expression_collect_param_direct_method_arg_uses(
                    value, param_name, func, visitor,
                );
            }
            Statement::Return { value, .. } => {
                if let Some(v) = value {
                    self.expression_collect_param_direct_method_arg_uses(
                        v, param_name, func, visitor,
                    );
                }
            }
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_collect_param_direct_method_arg_uses(
                    condition, param_name, func, visitor,
                );
                self.collect_param_direct_method_arg_uses(
                    then_block.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
                if let Some(b) = else_block {
                    self.collect_param_direct_method_arg_uses(
                        b.as_slice(),
                        param_name,
                        func,
                        visitor,
                    );
                }
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_collect_param_direct_method_arg_uses(
                    condition, param_name, func, visitor,
                );
                self.collect_param_direct_method_arg_uses(
                    body.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
            }
            Statement::For { body, iterable, .. } => {
                self.expression_collect_param_direct_method_arg_uses(
                    iterable, param_name, func, visitor,
                );
                self.collect_param_direct_method_arg_uses(
                    body.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
            }
            Statement::Loop { body, .. } => {
                self.collect_param_direct_method_arg_uses(
                    body.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
            }
            Statement::Match { value, arms, .. } => {
                self.expression_collect_param_direct_method_arg_uses(
                    value, param_name, func, visitor,
                );
                for arm in arms {
                    self.expression_collect_param_direct_method_arg_uses(
                        arm.body, param_name, func, visitor,
                    );
                }
            }
            Statement::Defer { statement, .. } => {
                self.statement_collect_param_direct_method_arg_uses(
                    statement, param_name, func, visitor,
                );
            }
            _ => {}
        }
    }


    fn expression_collect_param_direct_method_arg_uses<F>(
        &self,
        expr: &'ast Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        visitor: &mut F,
    ) where
        F: FnMut(&Expression<'ast>, &str, usize),
    {
        if let Some((object, method, arguments)) =
            crate::analyzer::stdlib_method_traits::decompose_collection_key_lookup(expr)
        {
            for (i, (_, arg)) in arguments.iter().enumerate() {
                if crate::codegen::rust::expression_helpers::expression_directly_uses_binding(
                    arg, param_name,
                ) {
                    visitor(object, method, i);
                }
            }
            self.expression_collect_param_direct_method_arg_uses(object, param_name, func, visitor);
            for (_, arg) in arguments {
                self.expression_collect_param_direct_method_arg_uses(
                    arg, param_name, func, visitor,
                );
            }
            return;
        }
        match expr {
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if crate::codegen::rust::expression_helpers::expression_directly_uses_binding(
                        arg, param_name,
                    ) {
                        visitor(object, method, i);
                    }
                }
                self.expression_collect_param_direct_method_arg_uses(
                    object, param_name, func, visitor,
                );
                for (_, arg) in arguments {
                    self.expression_collect_param_direct_method_arg_uses(
                        arg, param_name, func, visitor,
                    );
                }
            }
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                self.expression_collect_param_direct_method_arg_uses(
                    function, param_name, func, visitor,
                );
                for (_, arg) in arguments {
                    self.expression_collect_param_direct_method_arg_uses(
                        arg, param_name, func, visitor,
                    );
                }
            }
            Expression::Binary { left, right, .. } => {
                self.expression_collect_param_direct_method_arg_uses(
                    left, param_name, func, visitor,
                );
                self.expression_collect_param_direct_method_arg_uses(
                    right, param_name, func, visitor,
                );
            }
            Expression::Unary { operand, .. } => {
                self.expression_collect_param_direct_method_arg_uses(
                    operand, param_name, func, visitor,
                );
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_collect_param_direct_method_arg_uses(
                    object, param_name, func, visitor,
                );
            }
            Expression::Index { object, index, .. } => {
                self.expression_collect_param_direct_method_arg_uses(
                    object, param_name, func, visitor,
                );
                self.expression_collect_param_direct_method_arg_uses(
                    index, param_name, func, visitor,
                );
            }
            Expression::Block { statements, .. } => {
                self.collect_param_direct_method_arg_uses(
                    statements.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
            }
            _ => {}
        }
    }


    fn method_arg_is_key_method(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
        include_set_lookup: bool,
    ) -> bool {
        if arg_index != 0 {
            return false;
        }
        let receiver_ty = if let Expression::Identifier { name, .. } = object {
            func.parameters
                .iter()
                .find(|p| p.name == *name)
                .map(|p| &p.type_)
        } else if let Expression::FieldAccess { object, field, .. } = object {
            if matches!(&**object, Expression::Identifier { name, .. } if name == "self") {
                self.current_struct_name.as_ref().and_then(|sn| {
                    self.lookup_struct_field_types(sn)
                        .and_then(|fields| fields.get(field.as_str()))
                })
            } else {
                None
            }
        } else {
            None
        };
        if let Some(ty) = receiver_ty {
            let is_map = crate::codegen::rust::stdlib_method_traits::is_map_type(ty);
            let is_set =
                include_set_lookup && crate::codegen::rust::stdlib_method_traits::is_set_type(ty);
            if !is_map && !is_set {
                return false;
            }
            let rt = Self::type_to_name(ty);
            let rt_ref = rt.as_deref().or(match ty {
                Type::Parameterized(base, _) | Type::Custom(base) => Some(base.as_str()),
                _ => None,
            });
            return crate::codegen::rust::stdlib_method_traits::method_arg_expects_borrowed_reference_qualified(
                method,
                rt_ref,
                &self.signature_registry,
                0,
            ) || crate::codegen::rust::stdlib_method_traits::method_arg_needs_auto_borrow_at_index(
                method,
                rt_ref,
                &self.signature_registry,
                0,
            ) || (is_map
                && crate::codegen::rust::stdlib_method_traits::method_is_map_key_qualified(
                    method,
                    rt_ref,
                    &self.signature_registry,
                ));
        }
        let Some(rt) = (if let Expression::Identifier { name, .. } = object {
            func.parameters
                .iter()
                .find(|p| p.name == *name)
                .and_then(|p| Self::type_to_name(&p.type_))
                .or_else(|| self.infer_local_binding_type_name(func.body.as_slice(), name))
        } else {
            None
        })
        .or_else(|| self.mc_infer_method_receiver_type_name(object))
        .or_else(|| self.infer_type_name(object)) else {
            return false;
        };
        let base = rt.split('<').next().unwrap_or(rt.as_str());
        let is_map = crate::codegen::rust::stdlib_method_traits::is_map_type_name(base);
        let is_set = include_set_lookup
            && crate::codegen::rust::stdlib_method_traits::is_set_type_name(base);
        if !is_map && !is_set {
            return false;
        }
        crate::codegen::rust::stdlib_method_traits::method_arg_expects_borrowed_reference_qualified(
            method,
            Some(base),
            &self.signature_registry,
            0,
        ) || crate::codegen::rust::stdlib_method_traits::method_arg_needs_auto_borrow_at_index(
            method,
            Some(base),
            &self.signature_registry,
            0,
        ) || (is_map
            && crate::codegen::rust::stdlib_method_traits::method_is_map_key_qualified(
                method,
                Some(base),
                &self.signature_registry,
            ))
    }


    fn method_arg_is_qualified_key(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
        include_set_lookup: bool,
    ) -> bool {
        self.method_arg_is_key_method(object, method, arg_index, func, include_set_lookup)
            && self
                .receiver_param_type_from_expr(object, func)
                .is_some_and(crate::analyzer::stdlib_method_traits::is_qualified_map_type)
    }
}
