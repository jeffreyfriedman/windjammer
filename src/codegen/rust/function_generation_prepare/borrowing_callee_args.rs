//! A parameter passed to borrowing or mutably borrowing callees and method uses that borrow it.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    fn collect_param_borrowing_method_uses<F>(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
        visitor: &mut F,
    ) where
        F: FnMut(&Expression<'ast>, &str, usize),
    {
        for stmt in body {
            self.statement_collect_param_borrowing_method_uses(stmt, param_name, func, visitor);
        }
    }


    fn statement_collect_param_borrowing_method_uses<F>(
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
                self.expression_collect_param_borrowing_method_uses(
                    expr, param_name, func, visitor,
                );
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_collect_param_borrowing_method_uses(
                    value, param_name, func, visitor,
                );
                if let Some(b) = else_block {
                    self.collect_param_borrowing_method_uses(
                        b.as_slice(),
                        param_name,
                        func,
                        visitor,
                    );
                }
            }
            Statement::Assignment { value, .. } => {
                self.expression_collect_param_borrowing_method_uses(
                    value, param_name, func, visitor,
                );
            }
            Statement::Return { value, .. } => {
                if let Some(v) = value {
                    self.expression_collect_param_borrowing_method_uses(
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
                self.expression_collect_param_borrowing_method_uses(
                    condition, param_name, func, visitor,
                );
                self.collect_param_borrowing_method_uses(
                    then_block.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
                if let Some(b) = else_block {
                    self.collect_param_borrowing_method_uses(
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
                self.expression_collect_param_borrowing_method_uses(
                    condition, param_name, func, visitor,
                );
                self.collect_param_borrowing_method_uses(
                    body.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
            }
            Statement::For { body, iterable, .. } => {
                self.expression_collect_param_borrowing_method_uses(
                    iterable, param_name, func, visitor,
                );
                self.collect_param_borrowing_method_uses(
                    body.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
            }
            Statement::Loop { body, .. } => {
                self.collect_param_borrowing_method_uses(
                    body.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
            }
            Statement::Match { value, arms, .. } => {
                self.expression_collect_param_borrowing_method_uses(
                    value, param_name, func, visitor,
                );
                for arm in arms {
                    self.expression_collect_param_borrowing_method_uses(
                        arm.body, param_name, func, visitor,
                    );
                }
            }
            Statement::Defer { statement, .. } => {
                self.statement_collect_param_borrowing_method_uses(
                    statement, param_name, func, visitor,
                );
            }
            _ => {}
        }
    }


    fn expression_collect_param_borrowing_method_uses<F>(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        visitor: &mut F,
    ) where
        F: FnMut(&Expression<'ast>, &str, usize),
    {
        match expr {
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        && self.method_call_arg_expects_borrow(object, method, i, func)
                    {
                        visitor(object, method, i);
                    }
                }
                self.expression_collect_param_borrowing_method_uses(
                    object, param_name, func, visitor,
                );
                for (_, arg) in arguments {
                    self.expression_collect_param_borrowing_method_uses(
                        arg, param_name, func, visitor,
                    );
                }
            }
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                self.expression_collect_param_borrowing_method_uses(
                    function, param_name, func, visitor,
                );
                for (_, arg) in arguments {
                    self.expression_collect_param_borrowing_method_uses(
                        arg, param_name, func, visitor,
                    );
                }
            }
            Expression::Binary { left, right, .. } => {
                self.expression_collect_param_borrowing_method_uses(
                    left, param_name, func, visitor,
                );
                self.expression_collect_param_borrowing_method_uses(
                    right, param_name, func, visitor,
                );
            }
            Expression::Unary { operand, .. } => {
                self.expression_collect_param_borrowing_method_uses(
                    operand, param_name, func, visitor,
                );
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_collect_param_borrowing_method_uses(
                    object, param_name, func, visitor,
                );
            }
            Expression::Index { object, index, .. } => {
                self.expression_collect_param_borrowing_method_uses(
                    object, param_name, func, visitor,
                );
                self.expression_collect_param_borrowing_method_uses(
                    index, param_name, func, visitor,
                );
            }
            Expression::Block { statements, .. } => {
                self.collect_param_borrowing_method_uses(
                    statements.as_slice(),
                    param_name,
                    func,
                    visitor,
                );
            }
            _ => {}
        }
    }


    pub(super) fn statement_passes_param_to_mut_borrowing_callee(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. } => {
                self.expression_passes_param_to_mut_borrowing_callee(expr, param_name, func)
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_passes_param_to_mut_borrowing_callee(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_mut_borrowing_callee(b.as_slice(), param_name, func)
                    })
            }
            Statement::Assignment { value, .. } => {
                self.expression_passes_param_to_mut_borrowing_callee(value, param_name, func)
            }
            Statement::Return { value, .. } => value.is_some_and(|v| {
                self.expression_passes_param_to_mut_borrowing_callee(v, param_name, func)
            }),
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_param_to_mut_borrowing_callee(condition, param_name, func)
                    || self.param_passed_to_mut_borrowing_callee(
                        then_block.as_slice(),
                        param_name,
                        func,
                    )
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_mut_borrowing_callee(b.as_slice(), param_name, func)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_param_to_mut_borrowing_callee(condition, param_name, func)
                    || self.param_passed_to_mut_borrowing_callee(body.as_slice(), param_name, func)
            }
            Statement::For { body, iterable, .. } => {
                self.expression_passes_param_to_mut_borrowing_callee(iterable, param_name, func)
                    || self.param_passed_to_mut_borrowing_callee(body.as_slice(), param_name, func)
            }
            Statement::Loop { body, .. } => {
                self.param_passed_to_mut_borrowing_callee(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_passes_param_to_mut_borrowing_callee(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_param_to_mut_borrowing_callee(
                            arm.body, param_name, func,
                        )
                    })
            }
            Statement::Defer { statement, .. } => {
                self.statement_passes_param_to_mut_borrowing_callee(statement, param_name, func)
            }
            _ => false,
        }
    }


    pub(super) fn statement_passes_param_to_borrowing_callee(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. } => {
                self.expression_passes_param_to_borrowing_callee(expr, param_name, func)
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_passes_param_to_borrowing_callee(value, param_name, func)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_borrowing_callee(b.as_slice(), param_name, func)
                    })
            }
            Statement::Assignment { value, .. } => {
                self.expression_passes_param_to_borrowing_callee(value, param_name, func)
            }
            Statement::Return { value, .. } => value.is_some_and(|v| {
                self.expression_passes_param_to_borrowing_callee(v, param_name, func)
            }),
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_passes_param_to_borrowing_callee(condition, param_name, func)
                    || self.param_passed_to_borrowing_callee(
                        then_block.as_slice(),
                        param_name,
                        func,
                    )
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_passed_to_borrowing_callee(b.as_slice(), param_name, func)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_passes_param_to_borrowing_callee(condition, param_name, func)
                    || self.param_passed_to_borrowing_callee(body.as_slice(), param_name, func)
            }
            Statement::For { body, iterable, .. } => {
                self.expression_passes_param_to_borrowing_callee(iterable, param_name, func)
                    || self.param_passed_to_borrowing_callee(body.as_slice(), param_name, func)
            }
            Statement::Loop { body, .. } => {
                self.param_passed_to_borrowing_callee(body.as_slice(), param_name, func)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_passes_param_to_borrowing_callee(value, param_name, func)
                    || arms.iter().any(|arm| {
                        self.expression_passes_param_to_borrowing_callee(
                            arm.body, param_name, func,
                        )
                    })
            }
            Statement::Defer { statement, .. } => {
                self.statement_passes_param_to_borrowing_callee(statement, param_name, func)
            }
            _ => false,
        }
    }


    pub(super) fn infer_local_binding_type_name(
        &self,
        body: &[&'ast Statement<'ast>],
        name: &str,
    ) -> Option<String> {
        for stmt in body {
            if let Statement::Let {
                pattern: Pattern::Identifier(binding),
                value,
                else_block,
                ..
            } = stmt
            {
                if binding == name {
                    return self
                        .infer_expression_type(value)
                        .and_then(|t| crate::codegen::rust::CodeGenerator::type_to_name(&t));
                }
                if let Some(else_body) = else_block {
                    if let Some(tn) = self.infer_local_binding_type_name(else_body.as_slice(), name)
                    {
                        return Some(tn);
                    }
                }
            }
            let nested = match stmt {
                Statement::If {
                    then_block,
                    else_block,
                    ..
                } => {
                    let mut blocks = vec![then_block.as_slice()];
                    if let Some(e) = else_block {
                        blocks.push(e.as_slice());
                    }
                    blocks
                }
                Statement::While { body, .. }
                | Statement::Loop { body, .. } => vec![body.as_slice()],
                Statement::For { body, .. } => vec![body.as_slice()],
                Statement::Match { arms, .. } => arms
                    .iter()
                    .filter_map(|arm| match &arm.body {
                        Expression::Block { statements, .. } => Some(statements.as_slice()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            for block in nested {
                if let Some(tn) = self.infer_local_binding_type_name(block, name) {
                    return Some(tn);
                }
            }
        }
        None
    }


    fn expression_passes_param_to_mut_borrowing_callee(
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
                        && self.method_call_arg_expects_mut_borrow(object, method, i, func)
                    {
                        return true;
                    }
                }
                self.expression_passes_param_to_mut_borrowing_callee(object, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_passes_param_to_mut_borrowing_callee(arg, param_name, func)
                    })
            }
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                let call_arg_count = arguments.len();
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                        if let Some(sig) =
                            self.resolve_free_call_signature(function, Some(call_arg_count))
                        {
                            if self.signature_param_expects_mut_borrow(&sig, i) {
                                return true;
                            }
                        }
                    }
                }
                self.expression_passes_param_to_mut_borrowing_callee(function, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_passes_param_to_mut_borrowing_callee(arg, param_name, func)
                    })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_passes_param_to_mut_borrowing_callee(left, param_name, func)
                    || self.expression_passes_param_to_mut_borrowing_callee(right, param_name, func)
            }
            Expression::Unary { operand, .. } => {
                self.expression_passes_param_to_mut_borrowing_callee(operand, param_name, func)
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_passes_param_to_mut_borrowing_callee(object, param_name, func)
            }
            Expression::Index { object, index, .. } => {
                self.expression_passes_param_to_mut_borrowing_callee(object, param_name, func)
                    || self.expression_passes_param_to_mut_borrowing_callee(index, param_name, func)
            }
            Expression::Block { statements, .. } => {
                self.param_passed_to_mut_borrowing_callee(statements.as_slice(), param_name, func)
            }
            Expression::MacroInvocation { args, .. } => args.iter().any(|arg| {
                self.expression_passes_param_to_mut_borrowing_callee(arg, param_name, func)
            }),
            _ => false,
        }
    }


    fn expression_passes_param_to_borrowing_callee(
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
                        && self.method_call_arg_expects_borrow(object, method, i, func)
                    {
                        return true;
                    }
                }
                self.expression_passes_param_to_borrowing_callee(object, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_passes_param_to_borrowing_callee(arg, param_name, func)
                    })
            }
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                if let Some(callee_name) = self.callee_name_from_call_function(function) {
                    let is_enum_variant =
                        crate::analyzer::Analyzer::looks_like_enum_variant_constructor(
                            &callee_name,
                        ) || crate::type_classification::is_option_result_constructor(&callee_name);
                    if !is_enum_variant {
                        for (i, (_, arg)) in arguments.iter().enumerate() {
                            if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                                && self.free_call_arg_expects_borrow(&callee_name, i)
                            {
                                return true;
                            }
                        }
                    }
                }
                self.expression_passes_param_to_borrowing_callee(function, param_name, func)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_passes_param_to_borrowing_callee(arg, param_name, func)
                    })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_passes_param_to_borrowing_callee(left, param_name, func)
                    || self.expression_passes_param_to_borrowing_callee(right, param_name, func)
            }
            Expression::Unary { operand, .. } => {
                self.expression_passes_param_to_borrowing_callee(operand, param_name, func)
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_passes_param_to_borrowing_callee(object, param_name, func)
            }
            Expression::Index { object, index, .. } => {
                self.expression_passes_param_to_borrowing_callee(object, param_name, func)
                    || self.expression_passes_param_to_borrowing_callee(index, param_name, func)
            }
            Expression::Block { statements, .. } => {
                self.param_passed_to_borrowing_callee(statements.as_slice(), param_name, func)
            }
            Expression::MacroInvocation { name, args, .. } => {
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
                    for arg in args {
                        if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        {
                            return true;
                        }
                    }
                }
                args.iter().any(|arg| {
                    self.expression_passes_param_to_borrowing_callee(arg, param_name, func)
                })
            }
            _ => false,
        }
    }
}
