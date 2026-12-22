//! Parameter reads: for-loop iterables, read operands, deref, if/else branch use and name mentions.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// True when `param_name` is the iterable in `for _ in param` (consumes the collection).
    pub(in crate::codegen::rust) fn param_consumed_as_for_loop_iterable(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        for stmt in body {
            match stmt {
                Statement::For {
                    pattern,
                    iterable,
                    body,
                    ..
                } => {
                    if let Expression::Identifier { name, .. } = iterable {
                        if name == param_name {
                            // `for i in items { ... *i ... }` and field-read scans
                            // (`for m in metas { m.name == needle }`) are borrowed
                            // iteration, not a move of the Vec.
                            if let Pattern::Identifier(loop_var) = pattern {
                                if Self::statements_deref_identifier(loop_var, body.as_slice())
                                    || Self::for_loop_var_only_borrowed_reads(
                                        loop_var,
                                        body.as_slice(),
                                    )
                                {
                                    // fall through — not consumed
                                } else {
                                    return true;
                                }
                            } else {
                                return true;
                            }
                        }
                    }
                    if self.param_consumed_as_for_loop_iterable(body.as_slice(), param_name) {
                        return true;
                    }
                }
                Statement::If {
                    then_block,
                    else_block,
                    ..
                } => {
                    if self.param_consumed_as_for_loop_iterable(then_block.as_slice(), param_name) {
                        return true;
                    }
                    if let Some(e) = else_block {
                        if self.param_consumed_as_for_loop_iterable(e.as_slice(), param_name) {
                            return true;
                        }
                    }
                }
                Statement::While { body, .. } | Statement::Loop { body, .. } => {
                    if self.param_consumed_as_for_loop_iterable(body.as_slice(), param_name) {
                        return true;
                    }
                }
                Statement::Match { arms, .. } => {
                    for arm in arms {
                        if let Expression::Block { statements, .. } = arm.body {
                            if self.param_consumed_as_for_loop_iterable(statements, param_name) {
                                return true;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }


    /// Loop variable is only borrowed: field/method reads, not moved as a value
    // (`for m in metas { if m.name == needle }`).
    fn for_loop_var_only_borrowed_reads(name: &str, statements: &[&Statement<'ast>]) -> bool {
        !statements
            .iter()
            .any(|stmt| Self::statement_moves_for_loop_var(name, stmt))
            && statements
                .iter()
                .any(|stmt| Self::for_loop_stmt_mentions_var(name, stmt))
    }


    fn statement_moves_for_loop_var(name: &str, stmt: &Statement<'ast>) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            }
            | Statement::Let { value: expr, .. }
            | Statement::Assignment { value: expr, .. } => {
                Self::expr_moves_for_loop_var(name, expr)
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                Self::expr_moves_for_loop_var(name, condition)
                    || then_block
                        .iter()
                        .any(|s| Self::statement_moves_for_loop_var(name, s))
                    || else_block.as_ref().is_some_and(|b| {
                        b.iter()
                            .any(|s| Self::statement_moves_for_loop_var(name, s))
                    })
            }
            Statement::While {
                condition, body, ..
            } => {
                Self::expr_moves_for_loop_var(name, condition)
                    || body
                        .iter()
                        .any(|s| Self::statement_moves_for_loop_var(name, s))
            }
            Statement::For { iterable, body, .. } => {
                Self::expr_moves_for_loop_var(name, iterable)
                    || body
                        .iter()
                        .any(|s| Self::statement_moves_for_loop_var(name, s))
            }
            Statement::Match { value, arms, .. } => {
                Self::expr_moves_for_loop_var(name, value)
                    || arms.iter().any(|arm| match arm.body {
                        Expression::Block { statements, .. } => statements
                            .iter()
                            .any(|s| Self::statement_moves_for_loop_var(name, s)),
                        other => Self::expr_moves_for_loop_var(name, other),
                    })
            }
            Statement::Return { value: None, .. } => false,
            _ => false,
        }
    }


    fn expr_moves_for_loop_var(name: &str, expr: &Expression<'ast>) -> bool {
        match expr {
            Expression::Identifier { name: id, .. } => id == name,
            // P3.614: `let key = pair.0` / `return pair.1` moves non-Copy fields out of
            // the loop element — keep Owned `Vec` (do not demote to `&Vec`).
            // Compare sites still use `expr_moves_for_loop_var_under_compare`.
            Expression::FieldAccess { object, .. } => {
                matches!(
                    &**object,
                    Expression::Identifier { name: id, .. } if id == name
                ) || Self::expr_moves_for_loop_var_in_object(name, object)
            }
            Expression::MethodCall { object, .. } => {
                Self::expr_moves_for_loop_var_in_object(name, object)
            }
            Expression::Binary {
                left, right, op, ..
            } => {
                // P3.528 / `v == version` / ordering compares Copy or use
                // PartialEq by shared ref — not a move of the loop binding. Treating
                // compare ids as moves forced `for v in applied` to keep Owned `Vec`
                // and broke loop call sites (`apply_conn` E0382).
                if matches!(
                    op,
                    crate::parser::BinaryOp::Eq
                        | crate::parser::BinaryOp::Ne
                        | crate::parser::BinaryOp::Lt
                        | crate::parser::BinaryOp::Le
                        | crate::parser::BinaryOp::Gt
                        | crate::parser::BinaryOp::Ge
                ) {
                    Self::expr_moves_for_loop_var_under_compare(name, left)
                        || Self::expr_moves_for_loop_var_under_compare(name, right)
                } else {
                    Self::expr_moves_for_loop_var(name, left)
                        || Self::expr_moves_for_loop_var(name, right)
                }
            }
            Expression::Unary { operand, .. } => Self::expr_moves_for_loop_var(name, operand),
            Expression::Call { arguments, .. } => arguments
                .iter()
                .any(|(_, arg)| Self::expr_moves_for_loop_var(name, arg)),
            Expression::Index { object, index, .. } => {
                Self::expr_moves_for_loop_var(name, object)
                    || Self::expr_moves_for_loop_var(name, index)
            }
            _ => false,
        }
    }


    /// Under `==` / ordering, bare loop-var ids are not moves; nested calls still are.
    fn expr_moves_for_loop_var_under_compare(name: &str, expr: &Expression<'ast>) -> bool {
        match expr {
            Expression::Identifier { .. } => false,
            Expression::FieldAccess { object, .. } => {
                Self::expr_moves_for_loop_var_in_object(name, object)
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                Self::expr_moves_for_loop_var_in_object(name, object)
                    || arguments
                        .iter()
                        .any(|(_, arg)| Self::expr_moves_for_loop_var(name, arg))
            }
            Expression::Call { arguments, .. } => arguments
                .iter()
                .any(|(_, arg)| Self::expr_moves_for_loop_var(name, arg)),
            Expression::Binary {
                left, right, op, ..
            } => {
                if matches!(
                    op,
                    crate::parser::BinaryOp::Eq
                        | crate::parser::BinaryOp::Ne
                        | crate::parser::BinaryOp::Lt
                        | crate::parser::BinaryOp::Le
                        | crate::parser::BinaryOp::Gt
                        | crate::parser::BinaryOp::Ge
                ) {
                    Self::expr_moves_for_loop_var_under_compare(name, left)
                        || Self::expr_moves_for_loop_var_under_compare(name, right)
                } else {
                    Self::expr_moves_for_loop_var(name, left)
                        || Self::expr_moves_for_loop_var(name, right)
                }
            }
            Expression::Unary { operand, .. } => {
                Self::expr_moves_for_loop_var_under_compare(name, operand)
            }
            Expression::Index { object, index, .. } => {
                Self::expr_moves_for_loop_var_under_compare(name, object)
                    || Self::expr_moves_for_loop_var(name, index)
            }
            _ => false,
        }
    }


    /// Field/method receiver is a borrow, not a move of the loop var.
    fn expr_moves_for_loop_var_in_object(name: &str, object: &Expression<'ast>) -> bool {
        match object {
            Expression::Identifier { .. } => false,
            other => Self::expr_moves_for_loop_var(name, other),
        }
    }


    fn for_loop_stmt_mentions_var(name: &str, stmt: &Statement<'ast>) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            }
            | Statement::Let { value: expr, .. }
            | Statement::Assignment { value: expr, .. } => {
                Self::for_loop_expr_mentions_var(name, expr)
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                Self::for_loop_expr_mentions_var(name, condition)
                    || then_block
                        .iter()
                        .any(|s| Self::for_loop_stmt_mentions_var(name, s))
                    || else_block.as_ref().is_some_and(|b| {
                        b.iter().any(|s| Self::for_loop_stmt_mentions_var(name, s))
                    })
            }
            _ => false,
        }
    }


    fn for_loop_expr_mentions_var(name: &str, expr: &Expression<'ast>) -> bool {
        match expr {
            Expression::Identifier { name: id, .. } => id == name,
            Expression::FieldAccess { object, .. } | Expression::MethodCall { object, .. } => {
                Self::for_loop_expr_mentions_var(name, object)
            }
            Expression::Binary { left, right, .. } => {
                Self::for_loop_expr_mentions_var(name, left)
                    || Self::for_loop_expr_mentions_var(name, right)
            }
            Expression::Unary { operand, .. } => Self::for_loop_expr_mentions_var(name, operand),
            Expression::Call { arguments, .. } => arguments
                .iter()
                .any(|(_, arg)| Self::for_loop_expr_mentions_var(name, arg)),
            _ => false,
        }
    }


    fn statements_deref_identifier(name: &str, statements: &[&Statement<'ast>]) -> bool {
        statements.iter().any(|stmt| match stmt {
            Statement::Expression { expr, .. }
            | Statement::Let { value: expr, .. }
            | Statement::Assignment { value: expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => Self::expr_derefs_identifier(expr, name),
            Statement::If {
                then_block,
                else_block,
                ..
            } => {
                Self::statements_deref_identifier(name, then_block.as_slice())
                    || else_block
                        .as_ref()
                        .is_some_and(|b| Self::statements_deref_identifier(name, b.as_slice()))
            }
            Statement::While { body, .. }
            | Statement::For { body, .. }
            | Statement::Loop { body, .. } => {
                Self::statements_deref_identifier(name, body.as_slice())
            }
            _ => false,
        })
    }


    fn expr_derefs_identifier(expr: &Expression, name: &str) -> bool {
        match expr {
            Expression::Unary {
                op: UnaryOp::Deref,
                operand,
                ..
            } => matches!(&**operand, Expression::Identifier { name: id, .. } if id == name),
            Expression::Binary { left, right, .. } => {
                Self::expr_derefs_identifier(left, name)
                    || Self::expr_derefs_identifier(right, name)
            }
            Expression::Call { arguments, .. } => arguments
                .iter()
                .any(|(_, arg)| Self::expr_derefs_identifier(arg, name)),
            _ => false,
        }
    }


    /// True when `param_name` appears in a read context (comparison, field access chain, etc.).
    pub(in crate::codegen::rust) fn param_used_as_read_operand(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        for stmt in body {
            if self.statement_uses_param_as_read_operand(stmt, param_name) {
                return true;
            }
        }
        false
    }


    pub(super) fn statement_uses_param_as_read_operand(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_uses_param_as_read_operand(expr, param_name),
            Statement::Return { .. } => false,
            Statement::Let {
                pattern,
                value,
                else_block,
                ..
            } => {
                let discard = Self::is_discarding_let_pattern(pattern);
                (!discard && self.expression_uses_param_as_read_operand(value, param_name))
                    || else_block
                        .as_ref()
                        .is_some_and(|b| self.param_used_as_read_operand(b.as_slice(), param_name))
            }
            Statement::Assignment { value, .. } => {
                self.expression_uses_param_as_read_operand(value, param_name)
            }
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_uses_param_as_read_operand(condition, param_name)
                    || self.param_used_as_read_operand(then_block.as_slice(), param_name)
                    || else_block
                        .as_ref()
                        .is_some_and(|b| self.param_used_as_read_operand(b.as_slice(), param_name))
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_uses_param_as_read_operand(condition, param_name)
                    || self.param_used_as_read_operand(body.as_slice(), param_name)
            }
            Statement::For {
                pattern,
                body,
                iterable,
                ..
            } => {
                // `for x in items` consumes `items` unless the body only borrows
                // elements (`*i` or field/method reads).
                let iterable_consumes = matches!(
                    iterable,
                    Expression::Identifier { name, .. } if name == param_name
                ) && !matches!(
                    pattern,
                    Pattern::Identifier(loop_var)
                        if Self::statements_deref_identifier(loop_var, body.as_slice())
                            || Self::for_loop_var_only_borrowed_reads(loop_var, body.as_slice())
                );
                (!iterable_consumes
                    && self.expression_uses_param_as_read_operand(iterable, param_name))
                    || self.param_used_as_read_operand(body.as_slice(), param_name)
            }
            Statement::Loop { body, .. } => {
                self.param_used_as_read_operand(body.as_slice(), param_name)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_uses_param_as_read_operand(value, param_name)
                    || arms.iter().any(|arm| {
                        self.expression_uses_param_as_read_operand(arm.body, param_name)
                    })
            }
            Statement::Defer { statement, .. } => {
                self.statement_uses_param_as_read_operand(statement, param_name)
            }
            _ => false,
        }
    }


    pub(super) fn expression_uses_param_as_read_operand(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::Identifier { name, .. } if name == param_name => true,
            Expression::Binary { left, right, .. } => {
                self.expression_uses_param_as_read_operand(left, param_name)
                    || self.expression_uses_param_as_read_operand(right, param_name)
            }
            Expression::Unary { operand, .. } => {
                self.expression_uses_param_as_read_operand(operand, param_name)
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_uses_param_as_read_operand(object, param_name)
            }
            Expression::Index { object, index, .. } => {
                self.expression_uses_param_as_read_operand(object, param_name)
                    || self.expression_uses_param_as_read_operand(index, param_name)
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expression_uses_param_as_read_operand(object, param_name)
                    || arguments
                        .iter()
                        .any(|(_, arg)| self.expression_uses_param_as_read_operand(arg, param_name))
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_uses_param_as_read_operand(function, param_name)
                    || arguments
                        .iter()
                        .any(|(_, arg)| self.expression_uses_param_as_read_operand(arg, param_name))
            }
            Expression::Block { statements, .. } => {
                self.param_used_as_read_operand(statements.as_slice(), param_name)
            }
            Expression::Tuple { elements, .. } => elements
                .iter()
                .any(|elem| self.expression_uses_param_as_read_operand(elem, param_name)),
            Expression::Array { elements, .. } => elements
                .iter()
                .any(|elem| self.expression_uses_param_as_read_operand(elem, param_name)),
            Expression::MacroInvocation { args, .. } => args
                .iter()
                .any(|arg| self.expression_uses_param_as_read_operand(arg, param_name)),
            _ => false,
        }
    }


    /// Param bound into a returned struct field (e.g. `ItemView { name: name + "" }`).
    pub(in crate::codegen::rust) fn param_used_in_return_struct_string_field(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter().any(|stmt| {
            matches!(
                stmt,
                Statement::Return {
                    value: Some(Expression::StructLiteral { fields, .. }),
                    ..
                } if fields.iter().any(|(_, field_expr)| {
                    self.expression_uses_param_as_read_operand(field_expr, param_name)
                })
            )
        })
    }

    /// `if f(param) { ... param ... } else { ... param ... }` — owned outer formal (dogfood put_value).
    pub(in crate::codegen::rust) fn param_used_in_if_with_condition_and_branches(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter()
            .any(|stmt| self.stmt_has_if_with_condition_and_branches(param_name, stmt))
    }


    /// `if cond { ... param ... } else { ... param ... }` — keep owned outer param (value in both arms).
    pub(in crate::codegen::rust) fn param_used_in_if_else_both_branches(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter()
            .any(|stmt| self.stmt_has_if_else_both_branches(param_name, stmt))
    }


    fn stmt_has_if_else_both_branches(&self, param_name: &str, stmt: &Statement<'ast>) -> bool {
        match stmt {
            Statement::If {
                then_block,
                else_block: Some(else_block),
                ..
            } => {
                self.stmts_mention_param_name(param_name, then_block)
                    && self.stmts_mention_param_name(param_name, else_block)
            }
            Statement::If {
                then_block,
                else_block,
                ..
            } => {
                self.stmts_have_if_else_both_branches(param_name, then_block)
                    || else_block.as_ref().is_some_and(|block| {
                        self.stmts_have_if_else_both_branches(param_name, block)
                    })
            }
            _ => false,
        }
    }


    fn stmts_have_if_else_both_branches(
        &self,
        param_name: &str,
        stmts: &[&'ast Statement<'ast>],
    ) -> bool {
        stmts
            .iter()
            .any(|stmt| self.stmt_has_if_else_both_branches(param_name, stmt))
    }


    fn stmt_has_if_with_condition_and_branches(
        &self,
        param_name: &str,
        stmt: &Statement<'ast>,
    ) -> bool {
        match stmt {
            Statement::If {
                condition,
                then_block,
                else_block: Some(else_block),
                ..
            } => {
                (self.expr_mentions_param_name(param_name, condition)
                    && self.stmts_mention_param_name(param_name, then_block)
                    && self.stmts_mention_param_name(param_name, else_block))
                    || self.stmts_have_if_with_condition_and_branches(param_name, then_block)
                    || self.stmts_have_if_with_condition_and_branches(param_name, else_block)
            }
            Statement::If {
                condition,
                then_block,
                else_block: None,
                ..
            } => {
                (self.expr_mentions_param_name(param_name, condition)
                    && self.stmts_mention_param_name(param_name, then_block))
                    || self.stmts_have_if_with_condition_and_branches(param_name, then_block)
            }
            _ => false,
        }
    }


    fn stmts_have_if_with_condition_and_branches(
        &self,
        param_name: &str,
        stmts: &[&'ast Statement<'ast>],
    ) -> bool {
        stmts
            .iter()
            .any(|stmt| self.stmt_has_if_with_condition_and_branches(param_name, stmt))
    }


    fn stmts_mention_param_name(&self, param_name: &str, stmts: &[&'ast Statement<'ast>]) -> bool {
        stmts
            .iter()
            .any(|stmt| self.stmt_mentions_param_name(param_name, stmt))
    }


    fn stmt_mentions_param_name(&self, param_name: &str, stmt: &Statement<'ast>) -> bool {
        match stmt {
            Statement::Expression { expr, .. } => self.expr_mentions_param_name(param_name, expr),
            Statement::Return {
                value: Some(expr), ..
            } => self.expr_mentions_param_name(param_name, expr),
            Statement::Let { value, .. } => self.expr_mentions_param_name(param_name, value),
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expr_mentions_param_name(param_name, condition)
                    || self.stmts_mention_param_name(param_name, then_block)
                    || else_block
                        .as_ref()
                        .is_some_and(|block| self.stmts_mention_param_name(param_name, block))
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expr_mentions_param_name(param_name, condition)
                    || self.stmts_mention_param_name(param_name, body)
            }
            Statement::For { body, iterable, .. } => {
                self.expr_mentions_param_name(param_name, iterable)
                    || self.stmts_mention_param_name(param_name, body)
            }
            Statement::Loop { body, .. } => self.stmts_mention_param_name(param_name, body),
            Statement::Match { value, arms, .. } => {
                self.expr_mentions_param_name(param_name, value)
                    || arms
                        .iter()
                        .any(|arm| self.expr_mentions_param_name(param_name, arm.body))
            }
            _ => false,
        }
    }


    pub(super) fn expr_mentions_param_name(&self, param_name: &str, expr: &Expression<'ast>) -> bool {
        match expr {
            Expression::Identifier { name, .. } => name == param_name,
            Expression::FieldAccess { object, .. } => {
                self.expr_mentions_param_name(param_name, object)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expr_mentions_param_name(param_name, function)
                    || arguments
                        .iter()
                        .any(|(_, arg)| self.expr_mentions_param_name(param_name, arg))
            }
            Expression::Binary { left, right, .. } => {
                self.expr_mentions_param_name(param_name, left)
                    || self.expr_mentions_param_name(param_name, right)
            }
            Expression::Unary { operand, .. } => self.expr_mentions_param_name(param_name, operand),
            Expression::TryOp { expr, .. } => self.expr_mentions_param_name(param_name, expr),
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expr_mentions_param_name(param_name, object)
                    || arguments
                        .iter()
                        .any(|(_, arg)| self.expr_mentions_param_name(param_name, arg))
            }
            Expression::Block { statements, .. } => {
                self.stmts_mention_param_name(param_name, statements)
            }
            _ => false,
        }
    }
}
