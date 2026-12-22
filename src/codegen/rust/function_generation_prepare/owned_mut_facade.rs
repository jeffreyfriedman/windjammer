//! AppDeps-style owned-mut facade detection: a parameter only used as the root of field method calls.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

/// Usage classification for AppDeps-style owned-mut facade decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnedMutFacadeUsage {
    None,
    /// `deps.port.method(...)` / nested field access rooted at the param.
    FieldMethodReceiver,
    /// Bare `deps` as a value / direct `deps.method()` — not an owned-mut facade.
    Disallowed,
}

impl OwnedMutFacadeUsage {
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (OwnedMutFacadeUsage::Disallowed, _) | (_, OwnedMutFacadeUsage::Disallowed) => {
                OwnedMutFacadeUsage::Disallowed
            }
            (OwnedMutFacadeUsage::FieldMethodReceiver, _)
            | (_, OwnedMutFacadeUsage::FieldMethodReceiver) => {
                OwnedMutFacadeUsage::FieldMethodReceiver
            }
            (OwnedMutFacadeUsage::None, OwnedMutFacadeUsage::None) => OwnedMutFacadeUsage::None,
        }
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// True when every use of `param_name` is passing it as a call/method argument (no field reads).
    pub(in crate::codegen::rust) fn param_only_used_as_call_argument(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        self.param_passed_as_call_argument(body, param_name, func)
            && !self.param_has_use_outside_call_arguments(body, param_name, func)
    }


    /// MutBorrowed solely via nested field methods (`deps.port.append(...)`), not via
    /// passing the whole param to a `&mut T` formal. Emit owned `mut T` (dogfood).
    pub(in crate::codegen::rust) fn param_is_owned_mut_field_method_facade(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if self.param_passed_to_mut_borrowing_callee(body, param_name, func) {
            return false;
        }
        // Copy aggregates with nested `&mut self` field methods may keep owned when the
        // function returns a value computed from the local copy (`bump_counter` → i64).
        // Unit-returning mutators (`modify_nested` / `outer.inner.set`) still need `&mut`
        // so the caller's value is updated.
        let copy_nested_mut_keeps_owned = self.param_name_is_copy_aggregate(param_name)
            && func.return_type.as_ref().is_some_and(|t| {
                !matches!(t, Type::Custom(n) if n == "()" || n == "unit")
                    && !matches!(t, Type::Tuple(elems) if elems.is_empty())
            });
        let mut saw_field_method = false;
        for stmt in body {
            match self.statement_owned_mut_facade_usage(
                stmt,
                param_name,
                copy_nested_mut_keeps_owned,
            ) {
                OwnedMutFacadeUsage::None => {}
                OwnedMutFacadeUsage::FieldMethodReceiver => saw_field_method = true,
                OwnedMutFacadeUsage::Disallowed => return false,
            }
        }
        saw_field_method
    }


    fn statement_owned_mut_facade_usage(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
        copy_nested_mut_keeps_owned: bool,
    ) -> OwnedMutFacadeUsage {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_owned_mut_facade_usage(
                expr,
                param_name,
                copy_nested_mut_keeps_owned,
            ),
            Statement::Return { .. } => OwnedMutFacadeUsage::None,
            Statement::Let {
                value, else_block, ..
            } => {
                let mut usage = self.expression_owned_mut_facade_usage(
                    value,
                    param_name,
                    copy_nested_mut_keeps_owned,
                );
                if let Some(b) = else_block {
                    for s in b {
                        usage = usage.merge(self.statement_owned_mut_facade_usage(
                            s,
                            param_name,
                            copy_nested_mut_keeps_owned,
                        ));
                    }
                }
                usage
            }
            Statement::Assignment { target, value, .. } => {
                // Direct / nested field *writes* on the param require `&mut T` demotion.
                // Only `deps.port.method(...)` MethodCall receivers are owned-mut facades.
                let target_usage = match target {
                    Expression::Identifier { name, .. } if name == param_name => {
                        OwnedMutFacadeUsage::Disallowed
                    }
                    Expression::FieldAccess { object, .. } | Expression::Index { object, .. }
                        if Self::expr_is_param_field_chain(object, param_name)
                            || matches!(
                                **object,
                                Expression::Identifier { ref name, .. } if name == param_name
                            ) =>
                    {
                        OwnedMutFacadeUsage::Disallowed
                    }
                    _ => OwnedMutFacadeUsage::None,
                };
                target_usage.merge(self.expression_owned_mut_facade_usage(
                    value,
                    param_name,
                    copy_nested_mut_keeps_owned,
                ))
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                let mut usage = self.expression_owned_mut_facade_usage(
                    condition,
                    param_name,
                    copy_nested_mut_keeps_owned,
                );
                for s in then_block {
                    usage = usage.merge(self.statement_owned_mut_facade_usage(
                        s,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ));
                }
                if let Some(b) = else_block {
                    for s in b {
                        usage = usage.merge(self.statement_owned_mut_facade_usage(
                            s,
                            param_name,
                            copy_nested_mut_keeps_owned,
                        ));
                    }
                }
                usage
            }
            Statement::While {
                body, condition, ..
            } => {
                let mut usage = self.expression_owned_mut_facade_usage(
                    condition,
                    param_name,
                    copy_nested_mut_keeps_owned,
                );
                for s in body {
                    usage = usage.merge(self.statement_owned_mut_facade_usage(
                        s,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ));
                }
                usage
            }
            Statement::For { body, iterable, .. } => {
                let mut usage = self.expression_owned_mut_facade_usage(
                    iterable,
                    param_name,
                    copy_nested_mut_keeps_owned,
                );
                for s in body {
                    usage = usage.merge(self.statement_owned_mut_facade_usage(
                        s,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ));
                }
                usage
            }
            Statement::Loop { body, .. } => {
                let mut usage = OwnedMutFacadeUsage::None;
                for s in body {
                    usage = usage.merge(self.statement_owned_mut_facade_usage(
                        s,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ));
                }
                usage
            }
            Statement::Match { value, arms, .. } => {
                let mut usage = self.expression_owned_mut_facade_usage(
                    value,
                    param_name,
                    copy_nested_mut_keeps_owned,
                );
                for arm in arms {
                    usage = usage.merge(self.expression_owned_mut_facade_usage(
                        arm.body,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ));
                }
                usage
            }
            _ => OwnedMutFacadeUsage::None,
        }
    }


    fn expression_owned_mut_facade_usage(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        copy_nested_mut_keeps_owned: bool,
    ) -> OwnedMutFacadeUsage {
        match expr {
            Expression::Identifier { name, .. } if name == param_name => {
                OwnedMutFacadeUsage::Disallowed
            }
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                let recv = if Self::expr_is_param_field_chain(object, param_name) {
                    // `&self` methods on nested ports (`deps.writer.append`) keep an
                    // owned AppDeps bag. `&mut self` field methods on *non-Copy* parents
                    // (`outer.inner.set`, `grid.data.push`) require `&mut` on the parent.
                    // Copy aggregates with a non-unit return (`Deps.counter.increment` → i64)
                    // keep owned `mut Deps`; unit mutators still demote to `&mut`.
                    if self.nested_field_method_uses_shared_self(object, method, arguments.len())
                        || copy_nested_mut_keeps_owned
                    {
                        OwnedMutFacadeUsage::FieldMethodReceiver
                    } else {
                        OwnedMutFacadeUsage::Disallowed
                    }
                } else if matches!(
                    **object,
                    Expression::Identifier { ref name, .. } if name == param_name
                ) {
                    // Direct `param.method()` — keep `&mut T` demotion for data structs
                    // (including Copy: `grid.set` / `player.use_energy` → `&mut Grid`).
                    OwnedMutFacadeUsage::Disallowed
                } else {
                    self.expression_owned_mut_facade_usage(
                        object,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    )
                };
                arguments.iter().fold(recv, |acc, (_, arg)| {
                    acc.merge(self.expression_owned_mut_facade_usage(
                        arg,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ))
                })
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let mut usage = self.expression_owned_mut_facade_usage(
                    function,
                    param_name,
                    copy_nested_mut_keeps_owned,
                );
                for (_, arg) in arguments {
                    usage = usage.merge(self.expression_owned_mut_facade_usage(
                        arg,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ));
                }
                usage
            }
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                // Field/index *reads* are not owned-mut facades — only MethodCall
                // receivers on `param.field` count (handled above).
                self.expression_owned_mut_facade_usage(
                    object,
                    param_name,
                    copy_nested_mut_keeps_owned,
                )
            }
            Expression::Binary { left, right, .. } => self
                .expression_owned_mut_facade_usage(left, param_name, copy_nested_mut_keeps_owned)
                .merge(self.expression_owned_mut_facade_usage(
                    right,
                    param_name,
                    copy_nested_mut_keeps_owned,
                )),
            Expression::Unary { operand, .. } => self.expression_owned_mut_facade_usage(
                operand,
                param_name,
                copy_nested_mut_keeps_owned,
            ),
            Expression::StructLiteral { fields, .. } => {
                fields
                    .iter()
                    .fold(OwnedMutFacadeUsage::None, |acc, (_, v)| {
                        acc.merge(self.expression_owned_mut_facade_usage(
                            v,
                            param_name,
                            copy_nested_mut_keeps_owned,
                        ))
                    })
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                elements.iter().fold(OwnedMutFacadeUsage::None, |acc, e| {
                    acc.merge(self.expression_owned_mut_facade_usage(
                        e,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ))
                })
            }
            Expression::Block { statements, .. } => {
                let mut usage = OwnedMutFacadeUsage::None;
                for s in statements {
                    usage = usage.merge(self.statement_owned_mut_facade_usage(
                        s,
                        param_name,
                        copy_nested_mut_keeps_owned,
                    ));
                }
                usage
            }
            _ => OwnedMutFacadeUsage::None,
        }
    }


    /// True when the named current-function param is a Copy aggregate (pass-by-value).
    fn param_name_is_copy_aggregate(&self, param_name: &str) -> bool {
        self.current_function_params.iter().any(|p| {
            p.name == param_name
                && self.is_type_copy(&p.type_)
                && !crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
        })
    }


    /// True when `object.method` resolves to a shared-`self` (`&self`) receiver.
    ///
    /// Used to distinguish AppDeps port calls (`deps.writer.append` → `&self`) from
    /// mutating nested data (`outer.inner.set` / `grid.data.push` → `&mut self`).
    fn nested_field_method_uses_shared_self(
        &self,
        object: &Expression<'ast>,
        method: &str,
        _arg_count: usize,
    ) -> bool {
        let receiver_ty = self
            .mc_infer_method_receiver_type_name(object)
            .or_else(|| self.infer_type_name(object));
        let Some(rt) = receiver_ty else {
            // No receiver type yet: keep owned-bag preference during early multipass.
            return true;
        };
        let qualified = format!("{rt}::{method}");
        let leaf = rt.rsplit("::").next().unwrap_or(rt.as_str());
        let leaf_qualified = format!("{leaf}::{method}");
        let base = rt.split('<').next().unwrap_or(rt.as_str());
        let base_qualified = format!("{base}::{method}");
        for key in [&qualified, &leaf_qualified, &base_qualified] {
            if let Some(sig) = self
                .get_signature_with_global(key)
                .or_else(|| self.signature_registry.get_signature(key))
            {
                if sig.has_self_receiver {
                    return !matches!(
                        sig.param_ownership.first(),
                        Some(crate::analyzer::OwnershipMode::MutBorrowed)
                    );
                }
                return true;
            }
        }
        // Stdlib method table (Vec::push, etc.) — `to_function_signature` always inserts
        // MutBorrowed for self, which is correct for mutating stdlib methods.
        if let Some(ms) = self.lookup_method_signature(&rt, method) {
            if ms.has_self_receiver {
                let sig = ms.to_function_signature();
                return !matches!(
                    sig.param_ownership.first(),
                    Some(crate::analyzer::OwnershipMode::MutBorrowed)
                );
            }
        }
        true
    }


    /// True for `param.field` / `param.field.nested` / `param[i]` — not bare `param`.
    /// Bare identifiers must not count as field chains (otherwise `items.push` is treated
    /// as an AppDeps-style owned-mut facade and demotes `&mut Vec` → `mut Vec`).
    fn expr_is_param_field_chain(expr: &Expression<'ast>, param_name: &str) -> bool {
        match expr {
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                Self::expr_rooted_at_param(object, param_name)
            }
            _ => false,
        }
    }


    fn expr_rooted_at_param(expr: &Expression<'ast>, param_name: &str) -> bool {
        match expr {
            Expression::Identifier { name, .. } => name == param_name,
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                Self::expr_rooted_at_param(object, param_name)
            }
            _ => false,
        }
    }
}
