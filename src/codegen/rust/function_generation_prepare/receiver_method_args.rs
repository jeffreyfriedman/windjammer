//! A parameter passed as a method argument to self, field, other-param and owned-self receivers.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    pub(super) fn method_call_sibling_ast_expects_owned_arg(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if self.method_call_arg_formal_is_owned_non_copy(object, method, arg_index, func) {
            return true;
        }
        // Same-impl AST still says `find_index(key: string)` after codegen demoted to
        // `&str` — trust emitted shared-ref so wrappers (`set_bool`) demote too.
        if self.method_call_arg_emits_shared_rust_ref(object, method, arg_index, func) {
            return false;
        }
        if self.ast_sibling_method_arg_is_owned_non_copy_formal(method, arg_index) {
            return true;
        }
        self.method_call_callee_emits_owned_arg(object, method, arg_index, func)
    }


    /// True when codegen already emitted a shared `&T` / `&str` formal for this arg.
    pub(super) fn method_call_arg_emits_shared_rust_ref(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let Some(sig) = self.method_call_signature_for_arg(object, method, arg_index, func) else {
            return false;
        };
        let pidx = sig.arg_param_index(arg_index);
        if sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            == Some(true)
        {
            return true;
        }
        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx)
            || self.signature_param_expects_borrow(&sig, arg_index)
    }


    /// True when the callee's codegen-emitted (or AST-owned without shared-ref emission)
    /// contract takes this arg by value — not a readonly `&T` demotion like `MemoryEngine::get`.
    pub(super) fn method_call_callee_emits_owned_arg(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // Port-trait owned `string` formals beat impl-body `&str` convergence (E0053).
        if let Some(global) = self.global_signature_registry.as_ref() {
            if crate::codegen::rust::call_signature_resolution::global_trait_owned_plain_string_arg(
                global, method, arg_index,
            ) {
                return true;
            }
        }
        // P3.669: module-qualified runtime-std (`json::get`) borrows at Rust even when
        // multipass layers a bare `get` Owned WJ stub — not an owned sibling emitter.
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
        // Fresh shared-ref emission (`find_index(key: &str)`) beats same-impl AST Owned.
        // Only when emission is absent may AST Owned win over a stale preregister flag
        // (`Column` → `Table::column(col)` builder gate).
        if self.method_call_arg_emits_shared_rust_ref(object, method, arg_index, func) {
            return false;
        }
        if self.method_call_arg_formal_is_owned_non_copy(object, method, arg_index, func) {
            return true;
        }
        if let Some(sig) = self.method_call_signature_for_arg(object, method, arg_index, func) {
            let pidx = sig.arg_param_index(arg_index);
            if crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
                &sig, pidx,
            ) {
                return true;
            }
            if sig
                .forwarding_borrow_params
                .as_ref()
                .and_then(|flags| flags.get(pidx))
                .copied()
                .unwrap_or(false)
            {
                return false;
            }
            if sig
                .emitted_rust_ref_params
                .as_ref()
                .is_some_and(|flags| flags.get(pidx).copied() == Some(false))
            {
                return crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &sig, pidx,
                );
            }
        }
        false
    }


    /// True when `param_name` is passed to a method on a receiver other than `self` / `self.field`.
    pub(in crate::codegen::rust) fn param_passed_to_non_self_receiver_method_arg(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_to_non_self_receiver_method_arg(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    /// True when `param_name` is passed to a method whose receiver is `self` or `self.field`.
    pub(in crate::codegen::rust) fn param_passed_to_self_or_field_receiver_method_arg(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_to_self_or_field_receiver_method_arg(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    /// True when `param_name` is passed to a method whose receiver is another formal
    /// parameter (`items.push(item)` — `items` is a sibling param).
    pub(in crate::codegen::rust) fn param_passed_to_other_param_receiver_method_arg(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_to_other_param_receiver_method_arg(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    fn statement_passes_to_other_param_receiver_method_arg(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_passes_to_other_param_receiver_method_arg(expr, param_name, func),
            Statement::Return { .. } => false,
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_to_other_param_receiver_method_arg(
                    condition, param_name, func,
                ) || self.param_passed_to_other_param_receiver_method_arg(
                    then_block.as_slice(),
                    param_name,
                    func,
                ) || else_block.as_ref().is_some_and(|b| {
                    self.param_passed_to_other_param_receiver_method_arg(
                        b.as_slice(),
                        param_name,
                        func,
                    )
                })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_to_other_param_receiver_method_arg(
                    condition, param_name, func,
                ) || self.param_passed_to_other_param_receiver_method_arg(
                    body.as_slice(),
                    param_name,
                    func,
                )
            }
            Statement::For { body, iterable, .. } => {
                self.expression_passes_to_other_param_receiver_method_arg(
                    iterable, param_name, func,
                ) || self.param_passed_to_other_param_receiver_method_arg(
                    body.as_slice(),
                    param_name,
                    func,
                )
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_passes_to_other_param_receiver_method_arg(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_other_param_receiver_method_arg(
                            b.as_slice(),
                            param_name,
                            func,
                        )
                    })
            }
            Statement::Loop { body, .. } => self
                .param_passed_to_other_param_receiver_method_arg(body.as_slice(), param_name, func),
            Statement::Match { value, arms, .. } => {
                self.expression_passes_to_other_param_receiver_method_arg(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_to_other_param_receiver_method_arg(
                            arm.body, param_name, func,
                        )
                    })
            }
            Statement::Assignment { value, .. } => {
                self.expression_passes_to_other_param_receiver_method_arg(value, param_name, func)
            }
            Statement::Defer { statement, .. } => self
                .statement_passes_to_other_param_receiver_method_arg(statement, param_name, func),
            _ => false,
        }
    }


    fn expression_passes_to_other_param_receiver_method_arg(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match expr {
            Expression::MethodCall {
                object, arguments, ..
            } => {
                if let Expression::Identifier { name: recv, .. } = &**object {
                    if recv != param_name
                        && func.parameters.iter().any(|p| p.name == *recv)
                        && arguments.iter().any(|(_, arg)| {
                            matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        })
                    {
                        return true;
                    }
                }
                self.expression_passes_to_other_param_receiver_method_arg(object, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_passes_to_other_param_receiver_method_arg(
                            arg, param_name, func,
                        )
                    })
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_passes_to_other_param_receiver_method_arg(
                    function, param_name, func,
                ) || arguments.iter().any(|(_, arg)| {
                    self.expression_passes_to_other_param_receiver_method_arg(arg, param_name, func)
                })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_passes_to_other_param_receiver_method_arg(left, param_name, func)
                    || self.expression_passes_to_other_param_receiver_method_arg(
                        right, param_name, func,
                    )
            }
            Expression::Unary { operand, .. } => {
                self.expression_passes_to_other_param_receiver_method_arg(operand, param_name, func)
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_passes_to_other_param_receiver_method_arg(object, param_name, func)
            }
            Expression::Index { object, index, .. } => {
                self.expression_passes_to_other_param_receiver_method_arg(object, param_name, func)
                    || self.expression_passes_to_other_param_receiver_method_arg(
                        index, param_name, func,
                    )
            }
            Expression::Block { statements, .. } => self
                .param_passed_to_other_param_receiver_method_arg(
                    statements.as_slice(),
                    param_name,
                    func,
                ),
            _ => false,
        }
    }


    fn statement_passes_to_self_or_field_receiver_method_arg(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(expr, param_name, func)
            }
            Statement::Return { .. } => false,
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(
                    condition, param_name, func,
                ) || self.param_passed_to_self_or_field_receiver_method_arg(
                    then_block.as_slice(),
                    param_name,
                    func,
                ) || else_block.as_ref().is_some_and(|b| {
                    self.param_passed_to_self_or_field_receiver_method_arg(
                        b.as_slice(),
                        param_name,
                        func,
                    )
                })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(
                    condition, param_name, func,
                ) || self.param_passed_to_self_or_field_receiver_method_arg(
                    body.as_slice(),
                    param_name,
                    func,
                )
            }
            Statement::For { body, iterable, .. } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(
                    iterable, param_name, func,
                ) || self.param_passed_to_self_or_field_receiver_method_arg(
                    body.as_slice(),
                    param_name,
                    func,
                )
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_self_or_field_receiver_method_arg(
                            b.as_slice(),
                            param_name,
                            func,
                        )
                    })
            }
            Statement::Loop { body, .. } => self
                .param_passed_to_self_or_field_receiver_method_arg(
                    body.as_slice(),
                    param_name,
                    func,
                ),
            Statement::Match { value, arms, .. } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_to_self_or_field_receiver_method_arg(
                            arm.body, param_name, func,
                        )
                    })
            }
            Statement::Assignment { value, .. } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(value, param_name, func)
            }
            Statement::Defer { statement, .. } => self
                .statement_passes_to_self_or_field_receiver_method_arg(statement, param_name, func),
            _ => false,
        }
    }


    fn expression_passes_to_self_or_field_receiver_method_arg(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match expr {
            Expression::MethodCall {
                object, arguments, ..
            } => {
                if crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(
                    object,
                ) {
                    for (_, arg) in arguments {
                        if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        {
                            return true;
                        }
                    }
                }
                self.expression_passes_to_self_or_field_receiver_method_arg(
                    object, param_name, func,
                ) || arguments.iter().any(|(_, arg)| {
                    self.expression_passes_to_self_or_field_receiver_method_arg(
                        arg, param_name, func,
                    )
                })
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(
                    function, param_name, func,
                ) || arguments.iter().any(|(_, arg)| {
                    self.expression_passes_to_self_or_field_receiver_method_arg(
                        arg, param_name, func,
                    )
                })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(left, param_name, func)
                    || self.expression_passes_to_self_or_field_receiver_method_arg(
                        right, param_name, func,
                    )
            }
            Expression::Unary { operand, .. } => self
                .expression_passes_to_self_or_field_receiver_method_arg(operand, param_name, func),
            Expression::FieldAccess { object, .. } => self
                .expression_passes_to_self_or_field_receiver_method_arg(object, param_name, func),
            Expression::Index { object, index, .. } => {
                self.expression_passes_to_self_or_field_receiver_method_arg(
                    object, param_name, func,
                ) || self
                    .expression_passes_to_self_or_field_receiver_method_arg(index, param_name, func)
            }
            Expression::Block { statements, .. } => self
                .param_passed_to_self_or_field_receiver_method_arg(
                    statements.as_slice(),
                    param_name,
                    func,
                ),
            _ => false,
        }
    }


    fn statement_passes_to_non_self_receiver_method_arg(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_passes_to_non_self_receiver_method_arg(expr, param_name, func),
            Statement::Return { .. } => false,
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_to_non_self_receiver_method_arg(condition, param_name, func)
                    || self.param_passed_to_non_self_receiver_method_arg(
                        then_block.as_slice(),
                        param_name,
                        func,
                    )
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_non_self_receiver_method_arg(
                            b.as_slice(),
                            param_name,
                            func,
                        )
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_to_non_self_receiver_method_arg(condition, param_name, func)
                    || self.param_passed_to_non_self_receiver_method_arg(
                        body.as_slice(),
                        param_name,
                        func,
                    )
            }
            Statement::For { body, iterable, .. } => {
                self.expression_passes_to_non_self_receiver_method_arg(iterable, param_name, func)
                    || self.param_passed_to_non_self_receiver_method_arg(
                        body.as_slice(),
                        param_name,
                        func,
                    )
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_passes_to_non_self_receiver_method_arg(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_non_self_receiver_method_arg(
                            b.as_slice(),
                            param_name,
                            func,
                        )
                    })
            }
            Statement::Loop { body, .. } => {
                self.param_passed_to_non_self_receiver_method_arg(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_passes_to_non_self_receiver_method_arg(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_to_non_self_receiver_method_arg(
                            arm.body, param_name, func,
                        )
                    })
            }
            Statement::Assignment { value, .. } => {
                self.expression_passes_to_non_self_receiver_method_arg(value, param_name, func)
            }
            Statement::Defer { statement, .. } => {
                self.statement_passes_to_non_self_receiver_method_arg(statement, param_name, func)
            }
            _ => false,
        }
    }


    fn expression_passes_to_non_self_receiver_method_arg(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match expr {
            Expression::MethodCall {
                object, arguments, ..
            } => {
                if !crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(
                    object,
                ) {
                    for (_, arg) in arguments {
                        if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        {
                            return true;
                        }
                    }
                }
                self.expression_passes_to_non_self_receiver_method_arg(object, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_passes_to_non_self_receiver_method_arg(
                            arg, param_name, func,
                        )
                    })
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_passes_to_non_self_receiver_method_arg(function, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_passes_to_non_self_receiver_method_arg(
                            arg, param_name, func,
                        )
                    })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_passes_to_non_self_receiver_method_arg(left, param_name, func)
                    || self
                        .expression_passes_to_non_self_receiver_method_arg(right, param_name, func)
            }
            Expression::Unary { operand, .. } => {
                self.expression_passes_to_non_self_receiver_method_arg(operand, param_name, func)
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_passes_to_non_self_receiver_method_arg(object, param_name, func)
            }
            Expression::Index { object, index, .. } => {
                self.expression_passes_to_non_self_receiver_method_arg(object, param_name, func)
                    || self
                        .expression_passes_to_non_self_receiver_method_arg(index, param_name, func)
            }
            Expression::Block { statements, .. } => self
                .param_passed_to_non_self_receiver_method_arg(
                    statements.as_slice(),
                    param_name,
                    func,
                ),
            _ => false,
        }
    }


    /// True when `param_name` is passed to `self.some_method(...)` and the callee's WJ
    /// formal for that argument is an owned non-Copy type (patch_put/hot_put).
    pub(in crate::codegen::rust) fn param_passed_to_owned_self_method_arg(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_passes_to_owned_self_method_arg(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    fn statement_passes_to_owned_self_method_arg(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_passes_to_owned_self_method_arg(expr, param_name, func),
            Statement::Return { .. } => false,
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_to_owned_self_method_arg(condition, param_name, func)
                    || self.param_passed_to_owned_self_method_arg(
                        then_block.as_slice(),
                        param_name,
                        func,
                    )
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_owned_self_method_arg(b.as_slice(), param_name, func)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_to_owned_self_method_arg(condition, param_name, func)
                    || self.param_passed_to_owned_self_method_arg(body.as_slice(), param_name, func)
            }
            Statement::For { body, iterable, .. } => {
                self.expression_passes_to_owned_self_method_arg(iterable, param_name, func)
                    || self.param_passed_to_owned_self_method_arg(body.as_slice(), param_name, func)
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_passes_to_owned_self_method_arg(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_owned_self_method_arg(b.as_slice(), param_name, func)
                    })
            }
            Statement::Loop { body, .. } => {
                self.param_passed_to_owned_self_method_arg(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_passes_to_owned_self_method_arg(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_to_owned_self_method_arg(arm.body, param_name, func)
                    })
            }
            _ => false,
        }
    }


    fn expression_passes_to_owned_self_method_arg(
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
                if !matches!(object, Expression::Identifier { name, .. } if name == "self") {
                    return false;
                }
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        && self.method_call_sibling_ast_expects_owned_arg(object, method, i, func)
                    {
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }
}
