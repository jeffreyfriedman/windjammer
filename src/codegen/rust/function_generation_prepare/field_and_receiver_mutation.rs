//! Field or index writes, mutating methods through fields and direct method receivers of a parameter.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// The analyzer's `field_moved_parameters` fact: a non-Copy field or element of `param_name` is
    /// moved out by value. Codegen reads the fact; it does not re-walk the body (C5).
    pub(in crate::codegen::rust) fn param_has_field_or_index_move_binding(&self, param_name: &str) -> bool {
        self.current_field_moved_params.contains(param_name)
    }


    /// True when field-method calls on a Custom param are not real `&mut` mutations
    /// (readonly `deps.writer.reverse` / Copy AppDeps). Body-walk only — IR
    /// `ir_param_ownership_definitive` must win when the solver has a decision.
    pub(in crate::codegen::rust) fn param_false_mut_from_readonly_field_methods(
        &self,
        param: &crate::parser::Parameter<'ast>,
        func: &crate::parser::FunctionDecl<'ast>,
        analyzed: &crate::analyzer::AnalyzedFunction<'_>,
        require_no_field_mutated_set: bool,
    ) -> bool {
        matches!(&param.type_, crate::parser::Type::Custom(_))
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && (!require_no_field_mutated_set
                || !analyzed.field_mutated_parameters.contains(&param.name))
            && !self.param_has_field_or_index_write(func.body.as_slice(), &param.name)
            && !self.param_passed_as_call_argument(func.body.as_slice(), &param.name, func)
            && !self.param_is_direct_method_receiver(func.body.as_slice(), &param.name)
            && !self.param_has_mut_method_via_field_projection(func.body.as_slice(), &param.name)
    }


    /// True when the body assigns through a field/index of `param_name` (`p.x = …`, `p[i] = …`).
    pub(in crate::codegen::rust) fn param_has_field_or_index_write(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter()
            .any(|stmt| self.statement_has_field_or_index_write(stmt, param_name))
    }


    /// True when `param_name` is the direct receiver of a method call (`grid.set(…)`),
    /// not a field projection (`deps.writer.reverse(…)`).
    pub(in crate::codegen::rust) fn param_is_direct_method_receiver(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter()
            .any(|stmt| self.statement_has_direct_method_receiver(stmt, param_name))
    }


    /// True when a `&mut self` method is invoked through a field of `param_name`
    /// (`outer.inner.set(…)`). Readonly field methods (`deps.writer.reverse`) do not match.
    pub(in crate::codegen::rust) fn param_has_mut_method_via_field_projection(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter()
            .any(|stmt| self.statement_has_mut_method_via_field(stmt, param_name))
    }


    fn statement_has_mut_method_via_field(&self, stmt: &Statement<'ast>, param_name: &str) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_has_mut_method_via_field(expr, param_name),
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_has_mut_method_via_field(value, param_name)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_mut_method_via_field_projection(b.as_slice(), param_name)
                    })
            }
            Statement::Assignment { target, value, .. } => {
                self.expression_has_mut_method_via_field(target, param_name)
                    || self.expression_has_mut_method_via_field(value, param_name)
            }
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_has_mut_method_via_field(condition, param_name)
                    || self.param_has_mut_method_via_field_projection(
                        then_block.as_slice(),
                        param_name,
                    )
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_mut_method_via_field_projection(b.as_slice(), param_name)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_has_mut_method_via_field(condition, param_name)
                    || self.param_has_mut_method_via_field_projection(body.as_slice(), param_name)
            }
            Statement::For { body, .. } | Statement::Loop { body, .. } => {
                self.param_has_mut_method_via_field_projection(body.as_slice(), param_name)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_has_mut_method_via_field(value, param_name)
                    || arms
                        .iter()
                        .any(|arm| self.expression_has_mut_method_via_field(arm.body, param_name))
            }
            _ => false,
        }
    }


    fn expression_has_mut_method_via_field(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                let projects_param = matches!(
                    &**object,
                    Expression::FieldAccess { object: inner, .. }
                        if matches!(&**inner, Expression::Identifier { name, .. } if name == param_name)
                );
                if projects_param && self.method_receiver_is_mut_borrowed(object, method) {
                    return true;
                }
                self.expression_has_mut_method_via_field(object, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| self.expression_has_mut_method_via_field(a, param_name))
            }
            Expression::Block { statements, .. } => {
                self.param_has_mut_method_via_field_projection(statements.as_slice(), param_name)
            }
            Expression::Binary { left, right, .. } => {
                self.expression_has_mut_method_via_field(left, param_name)
                    || self.expression_has_mut_method_via_field(right, param_name)
            }
            Expression::Unary { operand, .. }
            | Expression::FieldAccess {
                object: operand, ..
            }
            | Expression::TryOp { expr: operand, .. }
            | Expression::Await { expr: operand, .. }
            | Expression::Cast { expr: operand, .. } => {
                self.expression_has_mut_method_via_field(operand, param_name)
            }
            Expression::Index { object, index, .. } => {
                self.expression_has_mut_method_via_field(object, param_name)
                    || self.expression_has_mut_method_via_field(index, param_name)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_has_mut_method_via_field(function, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| self.expression_has_mut_method_via_field(a, param_name))
            }
            _ => false,
        }
    }


    /// Whether `receiver.method(…)` requires `&mut self` (signature registry).
    fn method_receiver_is_mut_borrowed(&self, receiver: &Expression<'ast>, method: &str) -> bool {
        if let Expression::FieldAccess {
            object: inner,
            field,
            ..
        } = receiver
        {
            if let Expression::Identifier { name: owner, .. } = &**inner {
                if let Some(owner_ty) = self
                    .current_function_params
                    .iter()
                    .find(|p| p.name == *owner)
                    .map(|p| &p.type_)
                {
                    if let Some(sn) = crate::type_classification::type_to_registry_base(owner_ty) {
                        if let Some(field_ty) = self
                            .lookup_struct_field_types(&sn)
                            .and_then(|fields| fields.get(field.as_str()))
                        {
                            if let Some(ft) =
                                crate::type_classification::type_to_registry_base(field_ty)
                            {
                                if self.qualified_method_self_is_mut(&ft, method) {
                                    return true;
                                }
                            }
                        }
                    }
                }
            }
        }
        false
    }


    fn qualified_method_self_is_mut(&self, type_name: &str, method: &str) -> bool {
        let key = format!("{type_name}::{method}");
        let check = |sig: &crate::analyzer::FunctionSignature| {
            sig.has_self_receiver
                && sig
                    .param_ownership
                    .first()
                    .is_some_and(|o| matches!(o, crate::analyzer::OwnershipMode::MutBorrowed))
        };
        if self.get_signature_with_global(&key).is_some_and(check) {
            return true;
        }
        crate::analyzer::stdlib_method_traits::method_mutates_receiver_qualified(
            method,
            Some(type_name),
            crate::analyzer::SignatureRegistry::stdlib(),
        )
    }


    fn statement_has_direct_method_receiver(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_has_direct_method_receiver(expr, param_name),
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_has_direct_method_receiver(value, param_name)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_is_direct_method_receiver(b.as_slice(), param_name)
                    })
            }
            Statement::Assignment { target, value, .. } => {
                self.expression_has_direct_method_receiver(target, param_name)
                    || self.expression_has_direct_method_receiver(value, param_name)
            }
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_has_direct_method_receiver(condition, param_name)
                    || self.param_is_direct_method_receiver(then_block.as_slice(), param_name)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_is_direct_method_receiver(b.as_slice(), param_name)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_has_direct_method_receiver(condition, param_name)
                    || self.param_is_direct_method_receiver(body.as_slice(), param_name)
            }
            Statement::For { body, .. } | Statement::Loop { body, .. } => {
                self.param_is_direct_method_receiver(body.as_slice(), param_name)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_has_direct_method_receiver(value, param_name)
                    || arms.iter().any(|arm| {
                        self.expression_has_direct_method_receiver(arm.body, param_name)
                    })
            }
            _ => false,
        }
    }


    fn expression_has_direct_method_receiver(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::MethodCall {
                object, arguments, ..
            } => {
                matches!(&**object, Expression::Identifier { name, .. } if name == param_name)
                    || self.expression_has_direct_method_receiver(object, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| self.expression_has_direct_method_receiver(a, param_name))
            }
            Expression::Block { statements, .. } => {
                self.param_is_direct_method_receiver(statements.as_slice(), param_name)
            }
            Expression::Binary { left, right, .. } => {
                self.expression_has_direct_method_receiver(left, param_name)
                    || self.expression_has_direct_method_receiver(right, param_name)
            }
            Expression::Unary { operand, .. }
            | Expression::FieldAccess {
                object: operand, ..
            }
            | Expression::TryOp { expr: operand, .. }
            | Expression::Await { expr: operand, .. }
            | Expression::Cast { expr: operand, .. } => {
                self.expression_has_direct_method_receiver(operand, param_name)
            }
            Expression::Index { object, index, .. } => {
                self.expression_has_direct_method_receiver(object, param_name)
                    || self.expression_has_direct_method_receiver(index, param_name)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_has_direct_method_receiver(function, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| self.expression_has_direct_method_receiver(a, param_name))
            }
            _ => false,
        }
    }


    fn statement_has_field_or_index_write(&self, stmt: &Statement<'ast>, param_name: &str) -> bool {
        match stmt {
            Statement::Assignment { target, value, .. } => {
                Self::assignment_target_projects_param(target, param_name)
                    || self.expression_has_field_or_index_write(value, param_name)
            }
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_has_field_or_index_write(expr, param_name),
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_has_field_or_index_write(value, param_name)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_field_or_index_write(b.as_slice(), param_name)
                    })
            }
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_has_field_or_index_write(condition, param_name)
                    || self.param_has_field_or_index_write(then_block.as_slice(), param_name)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_field_or_index_write(b.as_slice(), param_name)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_has_field_or_index_write(condition, param_name)
                    || self.param_has_field_or_index_write(body.as_slice(), param_name)
            }
            Statement::For { body, .. } | Statement::Loop { body, .. } => {
                self.param_has_field_or_index_write(body.as_slice(), param_name)
            }
            Statement::Match { value, arms, .. } => {
                self.expression_has_field_or_index_write(value, param_name)
                    || arms
                        .iter()
                        .any(|arm| self.expression_has_field_or_index_write(arm.body, param_name))
            }
            _ => false,
        }
    }


    fn expression_has_field_or_index_write(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::Block { statements, .. } => {
                self.param_has_field_or_index_write(statements.as_slice(), param_name)
            }
            Expression::Binary { left, right, .. } => {
                self.expression_has_field_or_index_write(left, param_name)
                    || self.expression_has_field_or_index_write(right, param_name)
            }
            Expression::Unary { operand, .. }
            | Expression::FieldAccess {
                object: operand, ..
            }
            | Expression::TryOp { expr: operand, .. }
            | Expression::Await { expr: operand, .. }
            | Expression::Cast { expr: operand, .. } => {
                self.expression_has_field_or_index_write(operand, param_name)
            }
            Expression::Index { object, index, .. } => {
                self.expression_has_field_or_index_write(object, param_name)
                    || self.expression_has_field_or_index_write(index, param_name)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_has_field_or_index_write(function, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| self.expression_has_field_or_index_write(a, param_name))
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expression_has_field_or_index_write(object, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| self.expression_has_field_or_index_write(a, param_name))
            }
            _ => false,
        }
    }


    /// Rust type for a borrowed formal (`&str` when Phase 2 applies, else `&T`).
    pub(in crate::codegen::rust) fn borrowed_formal_rust_type_for_param(
        &self,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
        param_idx: usize,
    ) -> String {
        let is_string = matches!(param.type_, Type::String)
            || matches!(param.type_, Type::Custom(ref name) if name == "string");
        if is_string {
            // @string_ref forces &String even when Phase 2 would choose &str.
            if param.pins_string_ref() {
                return "&String".to_string();
            }
            // Vec::contains / binary_search need &T (= &String for Vec<String>).
            if self.param_passed_to_slice_search_string_elem(
                func.body.as_slice(),
                &param.name,
                func,
            ) || self.param_passed_to_string_ref_formal_callee(
                func.body.as_slice(),
                &param.name,
                func,
            ) {
                return "&String".to_string();
            }
            let registry_str_ref = self
                .get_signature_with_global(&func.name)
                .and_then(|sig| sig.param_types.get(param_idx))
                .is_some_and(|ty| {
                    matches!(
                        ty,
                        Type::Reference(inner)
                            if matches!(&**inner, Type::Custom(n) if n == "str")
                    )
                });
            let registry_string_ref = self
                .get_signature_with_global(&func.name)
                .and_then(|sig| sig.param_types.get(param_idx))
                .is_some_and(|ty| {
                    matches!(
                        ty,
                        Type::Reference(inner)
                            if matches!(&**inner, Type::String)
                                || matches!(&**inner, Type::Custom(n) if n == "string")
                    )
                });
            // Stale multipass `Reference(String)` must not force `&String` unless the
            // parameter genuinely needs `&String` (@string_ref / Vec::contains search).
            if registry_string_ref {
                if param.pins_string_ref()
                    || self.param_passed_to_slice_search_string_elem(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                {
                    return "&String".to_string();
                }
                return "&str".to_string();
            }
            if self.str_ref_optimized_params.contains(&param.name) || registry_str_ref {
                return "&str".to_string();
            }
            return "&str".to_string();
        }
        if matches!(param.type_, Type::Reference(_)) { self.type_to_rust(&param.type_) } else { format!("&{}", self.type_to_rust(&param.type_)) } // declared `&T` is the borrow
    }
}
