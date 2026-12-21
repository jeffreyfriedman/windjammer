//! Owning uses of a parameter: string-add operands, owning method calls, formatting-only and unreferenced params.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// `param` used as the owned lhs of string `+` (P3.264 concat2 / overlay_row).
    ///
    /// Leaf `param + ""` alone is a readonly empty-append temp (demote to `&str` —
    /// `parse_twice(json + "")`). Nested concat chains
    /// (`(left + "") + (right + "")`) still count as owned concat lhs so pub free-fn
    /// formals stay `String` (a downstream application `concat2` / overlay_row).
    pub(in crate::codegen::rust) fn param_used_as_owned_string_add_operand(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        fn expr_uses_owned_add_lhs<'ast>(
            expr: &Expression<'ast>,
            param_name: &str,
            under_string_add: bool,
        ) -> bool {
            match expr {
                Expression::Binary {
                    op: crate::parser::BinaryOp::Add,
                    left,
                    right,
                    ..
                } => {
                    let left_is_param = matches!(
                        &**left,
                        Expression::Identifier { name, .. } if name == param_name
                    );
                    let right_is_empty_string = matches!(
                        &**right,
                        Expression::Literal {
                            value: crate::parser::Literal::String(s),
                            ..
                        } if s.is_empty()
                    );
                    // Real concat (`param + "x"`) always owns. Empty-append owns only when
                    // nested under another string `+` (concat2 chains), not as a leaf temp.
                    if left_is_param && (!right_is_empty_string || under_string_add) {
                        return true;
                    }
                    expr_uses_owned_add_lhs(left, param_name, true)
                        || expr_uses_owned_add_lhs(right, param_name, true)
                }
                Expression::Binary { left, right, .. } => {
                    expr_uses_owned_add_lhs(left, param_name, under_string_add)
                        || expr_uses_owned_add_lhs(right, param_name, under_string_add)
                }
                Expression::Call { arguments, .. } | Expression::MethodCall { arguments, .. } => {
                    arguments
                        .iter()
                        .any(|(_, a)| expr_uses_owned_add_lhs(a, param_name, false))
                }
                Expression::Unary { operand, .. } => {
                    expr_uses_owned_add_lhs(operand, param_name, under_string_add)
                }
                Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                    expr_uses_owned_add_lhs(object, param_name, under_string_add)
                }
                Expression::StructLiteral { fields, .. } => fields
                    .iter()
                    .any(|(_, v)| expr_uses_owned_add_lhs(v, param_name, under_string_add)),
                Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements
                    .iter()
                    .any(|el| expr_uses_owned_add_lhs(el, param_name, under_string_add)),
                _ => false,
            }
        }
        for stmt in body {
            let expr = match stmt {
                Statement::Return { value: Some(v), .. } => Some(*v),
                Statement::Expression { expr, .. } => Some(*expr),
                Statement::Let { value, .. } => Some(*value),
                _ => None,
            };
            if expr.is_some_and(|e| expr_uses_owned_add_lhs(e, param_name, false)) {
                return true;
            }
        }
        false
    }


    pub(in crate::codegen::rust) fn param_has_owning_method_use(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_has_owning_method_use(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    /// Like `param_has_owning_method_use`, but only MethodCall *argument* sites count
    /// (builder forwards). Free-fn Call ownership alone must not drive pub Into
    /// (`format_body` → `pretty`, P3.601).
    pub(in crate::codegen::rust) fn param_has_owning_method_call_arg_use(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_has_owning_method_call_arg_use(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    fn statement_has_owning_method_call_arg_use(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_has_owning_method_call_arg_use(expr, param_name, func),
            Statement::Return { .. } => false,
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_has_owning_method_call_arg_use(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_owning_method_call_arg_use(b.as_slice(), param_name, func)
                    })
            }
            Statement::Assignment { value, .. } => {
                self.expression_has_owning_method_call_arg_use(value, param_name, func)
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.expression_has_owning_method_call_arg_use(condition, param_name, func)
                    || self.param_has_owning_method_call_arg_use(
                        then_block.as_slice(),
                        param_name,
                        func,
                    )
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_owning_method_call_arg_use(b.as_slice(), param_name, func)
                    })
            }
            Statement::While {
                condition, body, ..
            } => {
                self.expression_has_owning_method_call_arg_use(condition, param_name, func)
                    || self.param_has_owning_method_call_arg_use(body.as_slice(), param_name, func)
            }
            Statement::For { iterable, body, .. } => {
                self.expression_has_owning_method_call_arg_use(iterable, param_name, func)
                    || self.param_has_owning_method_call_arg_use(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_has_owning_method_call_arg_use(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_has_owning_method_call_arg_use(arm.body, param_name, func)
                    })
            }
            _ => false,
        }
    }


    fn expression_has_owning_method_call_arg_use(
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
                    let arg_is_param_or_field =
                        matches!(
                            arg,
                            Expression::Identifier { name, .. } if name == param_name
                        ) || Self::expr_is_field_or_index_of_param(arg, param_name);
                    if arg_is_param_or_field {
                        // WJ AST / registry owned formals beat stale shared-ref metadata
                        // (`BasePart::has_key(key: Key)` → `get(&key)` must still move at
                        // `latest.has_key(key)`).
                        if self.method_call_arg_formal_is_owned_non_copy(object, method, i, func)
                            || self
                                .method_call_sibling_ast_expects_owned_arg(object, method, i, func)
                        {
                            return true;
                        }
                        // Emitted `&str` / shared-ref siblings are not owning uses.
                        if self.method_call_arg_emits_shared_rust_ref(object, method, i, func) {
                            continue;
                        }
                    }
                }
                self.expression_has_owning_method_call_arg_use(object, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_has_owning_method_call_arg_use(arg, param_name, func)
                    })
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                // Free calls never count for builder-forward Into — recurse only.
                self.expression_has_owning_method_call_arg_use(function, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_has_owning_method_call_arg_use(arg, param_name, func)
                    })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_has_owning_method_call_arg_use(left, param_name, func)
                    || self.expression_has_owning_method_call_arg_use(right, param_name, func)
            }
            Expression::Unary { operand, .. } => {
                self.expression_has_owning_method_call_arg_use(operand, param_name, func)
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_has_owning_method_call_arg_use(object, param_name, func)
            }
            Expression::Index { object, index, .. } => {
                self.expression_has_owning_method_call_arg_use(object, param_name, func)
                    || self.expression_has_owning_method_call_arg_use(index, param_name, func)
            }
            Expression::Block { statements, .. } => {
                self.param_has_owning_method_call_arg_use(statements.as_slice(), param_name, func)
            }
            _ => false,
        }
    }


    fn statement_has_owning_method_use(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_has_owning_method_use(expr, param_name, func),
            Statement::Return { .. } => false,
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_has_owning_method_use(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_owning_method_use(b.as_slice(), param_name, func)
                    })
            }
            Statement::Assignment { value, .. } => {
                self.expression_has_owning_method_use(value, param_name, func)
            }
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_has_owning_method_use(condition, param_name, func)
                    || self.param_has_owning_method_use(then_block.as_slice(), param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_owning_method_use(b.as_slice(), param_name, func)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_has_owning_method_use(condition, param_name, func)
                    || self.param_has_owning_method_use(body.as_slice(), param_name, func)
            }
            Statement::For { body, iterable, .. } => {
                self.expression_has_owning_method_use(iterable, param_name, func)
                    || self.param_has_owning_method_use(body.as_slice(), param_name, func)
            }
            Statement::Loop { body, .. } => {
                self.param_has_owning_method_use(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_has_owning_method_use(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_has_owning_method_use(arm.body, param_name, func)
                    })
            }
            Statement::Defer { statement, .. } => {
                self.statement_has_owning_method_use(statement, param_name, func)
            }
            _ => false,
        }
    }


    /// True when `expr` is a field/index chain rooted at `param_name`
    /// (`request.email`, `row.columns[i]`).
    pub(super) fn expr_is_field_or_index_of_param(expr: &Expression<'_>, param_name: &str) -> bool {
        match expr {
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                match &**object {
                    Expression::Identifier { name, .. } => name == param_name,
                    other => Self::expr_is_field_or_index_of_param(other, param_name),
                }
            }
            _ => false,
        }
    }


    /// `param` or `param + "…"` / `param + ""` as a call argument (owned forward into
    /// concat2 / overlay helpers). Leaf empty-append into borrowed text callees still
    /// demotes via `param_only_forwards_to_borrowed_text_callees`.
    pub(super) fn expr_is_param_or_string_add_lhs(expr: &Expression<'_>, param_name: &str) -> bool {
        match expr {
            Expression::Identifier { name, .. } => name == param_name,
            Expression::Binary {
                op: crate::parser::BinaryOp::Add,
                left,
                right,
                ..
            } => {
                matches!(
                    &**left,
                    Expression::Identifier { name, .. } if name == param_name
                ) && matches!(
                    &**right,
                    Expression::Literal {
                        value: crate::parser::Literal::String(_),
                        ..
                    }
                )
            }
            _ => false,
        }
    }


    pub(super) fn callee_name_is_borrow_only_formatting(name: &str) -> bool {
        matches!(
            name,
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
        )
    }


    /// Single-expression text helpers (`temp_path`) — only use is a formatting macro arg.
    /// Pub API placeholder formals never referenced in the body (`replay_all(path: string)`).
    pub(in crate::codegen::rust) fn param_is_unreferenced_in_body(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        !self.param_used_as_read_operand(body, param_name)
            && !self.param_passed_as_call_argument(body, param_name, func)
            && !self.param_has_owning_method_use(body, param_name, func)
            && !self.param_stored_in_owned_payload(body, param_name)
    }


    fn expression_is_borrow_only_format_use_of_param(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::MacroInvocation { name, args, .. } => {
                if !Self::callee_name_is_borrow_only_formatting(name) {
                    return false;
                }
                args.iter().any(
                    |arg| matches!(arg, Expression::Identifier { name, .. } if name == param_name),
                )
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let Expression::Identifier { name, .. } = &**function else {
                    return false;
                };
                if !Self::callee_name_is_borrow_only_formatting(name) {
                    return false;
                }
                arguments.iter().any(|(_, arg)| {
                    matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                })
            }
            _ => false,
        }
    }


    pub(in crate::codegen::rust) fn param_only_appears_in_formatting_macro(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter().any(|stmt| match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_is_borrow_only_format_use_of_param(expr, param_name),
            _ => false,
        })
    }


    fn expression_has_owning_method_use(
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
                // Owned-self receiver methods (`resp.header(...)`) consume the param.
                if matches!(
                    object,
                    Expression::Identifier { name, .. } if name == param_name
                ) {
                    let receiver_type = self.infer_type_name(object).or_else(|| {
                        self.infer_local_binding_type_name(func.body.as_slice(), param_name)
                    });
                    let readonly_receiver = receiver_type.as_deref().is_some_and(|rt| {
                        crate::codegen::rust::stdlib_method_traits::is_known_readonly_qualified(
                            method,
                            Some(rt),
                            &self.signature_registry,
                        ) || self.global_signature_registry.as_ref().is_some_and(|g| {
                            crate::codegen::rust::stdlib_method_traits::is_known_readonly_qualified(
                                method,
                                Some(rt),
                                g,
                            )
                        })
                    });
                    if !readonly_receiver
                        && self.method_call_receiver_expects_owned_self(object, method, func)
                    {
                        return true;
                    }
                }
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    let arg_is_param_or_field =
                        matches!(
                            arg,
                            Expression::Identifier { name, .. } if name == param_name
                        ) || Self::expr_is_field_or_index_of_param(arg, param_name);
                    if arg_is_param_or_field {
                        // Owned AST / emitted String formals beat stale borrow flags
                        // (P3.601; `has_key(key: Key)` must count before readonly
                        // `get` convergence marks the slot shared-ref).
                        if self.method_call_arg_formal_is_owned_non_copy(object, method, i, func)
                            || self
                                .method_call_sibling_ast_expects_owned_arg(object, method, i, func)
                        {
                            return true;
                        }
                        // Codegen-confirmed shared-ref (`find_index(&str)`) is not owning —
                        // must not block outer demotion (`set_bool` → `&str`).
                        if self.method_call_arg_emits_shared_rust_ref(object, method, i, func) {
                            continue;
                        }
                        if self.method_call_arg_expects_borrow(object, method, i, func) {
                            continue;
                        }
                    }
                }
                self.expression_has_owning_method_use(object, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_has_owning_method_use(arg, param_name, func)
                    })
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                if let Expression::Identifier { name, .. } = &**function {
                    if Self::callee_name_is_borrow_only_formatting(name) {
                        return false;
                    }
                }
                let call_arg_count = arguments.len();
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    let arg_is_param_or_field =
                        matches!(
                            arg,
                            Expression::Identifier { name, .. } if name == param_name
                        ) || Self::expr_is_field_or_index_of_param(arg, param_name);
                    if arg_is_param_or_field {
                        if let Some(sig) =
                            self.resolve_free_call_signature(function, Some(call_arg_count))
                        {
                            // Runtime AsRef text helpers (`strings::len`, `is_empty`, …) are
                            // readonly — must not block owned-formal retention.
                            if self.callee_signature_is_asref_str_runtime(&sig) {
                                continue;
                            }
                            if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                &sig, i,
                            ) || crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                                &sig, i,
                            ) {
                                return true;
                            }
                        }
                    }
                }
                self.expression_has_owning_method_use(function, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_has_owning_method_use(arg, param_name, func)
                    })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_has_owning_method_use(left, param_name, func)
                    || self.expression_has_owning_method_use(right, param_name, func)
            }
            Expression::Unary { operand, .. } => {
                self.expression_has_owning_method_use(operand, param_name, func)
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_has_owning_method_use(object, param_name, func)
            }
            Expression::Index { object, index, .. } => {
                self.expression_has_owning_method_use(object, param_name, func)
                    || self.expression_has_owning_method_use(index, param_name, func)
            }
            Expression::Block { statements, .. } => {
                self.param_has_owning_method_use(statements.as_slice(), param_name, func)
            }
            _ => false,
        }
    }
}
