//! How a parameter is used in expressions: field/index projections, readonly uses, uses outside call arguments.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

/// How a parameter appears in an expression tree (for readonly demotion decisions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectionUsage {
    None,
    FieldOrIndexOnly,
    BareOrOther,
}

impl ProjectionUsage {
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (ProjectionUsage::BareOrOther, _) | (_, ProjectionUsage::BareOrOther) => {
                ProjectionUsage::BareOrOther
            }
            (ProjectionUsage::FieldOrIndexOnly, _) | (_, ProjectionUsage::FieldOrIndexOnly) => {
                ProjectionUsage::FieldOrIndexOnly
            }
            (ProjectionUsage::None, ProjectionUsage::None) => ProjectionUsage::None,
        }
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// Read-only use including `let _ = param.field` discard bindings (dogfood apply_patch_put value).
    pub(in crate::codegen::rust) fn param_has_readonly_expression_use(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        for stmt in body {
            match stmt {
                Statement::Let {
                    value, else_block, ..
                } => {
                    if self.expression_uses_param_as_read_operand(value, param_name) {
                        return true;
                    }
                    if else_block.as_ref().is_some_and(|b| {
                        self.param_has_readonly_expression_use(b.as_slice(), param_name)
                    }) {
                        return true;
                    }
                }
                _ => {
                    if self.statement_uses_param_as_read_operand(stmt, param_name) {
                        return true;
                    }
                }
            }
        }
        false
    }


    pub(in crate::codegen::rust) fn function_return_is_text(
        &self,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        fn type_is_text(t: &Type) -> bool {
            crate::codegen::rust::types::is_windjammer_text_type(t)
        }
        fn type_is_text_result(t: &Type) -> bool {
            match t {
                Type::Result(ok, _) => type_is_text(ok),
                Type::Parameterized(name, args) if name == "Result" => {
                    args.first().is_some_and(type_is_text)
                }
                _ => false,
            }
        }
        match func.return_type.as_ref() {
            Some(t) if type_is_text(t) => true,
            Some(t) if type_is_text_result(t) => true,
            Some(Type::Parameterized(name, args)) if name == "Result" => {
                args.first().is_some_and(type_is_text)
            }
            _ => false,
        }
    }


    /// True when every mention of `param_name` is under a field/index projection
    /// (`param.field`, `param[i]`, `param.field.method()`), never as a bare value.
    ///
    /// Distinguishes `let _ = value.data.len()` (field projection → may borrow) from
    /// `let _ = (key, value)` (bare move into tuple → keep owned).
    /// Store APIs (`put(key, value)`) keep owned `Key` when a sibling param is consumed
    /// in the body even though `key` only appears in field projections (`key.bytes.len()`).
    pub(in crate::codegen::rust) fn param_multiparam_store_keeps_owned_key_formal(
        &self,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if param.name == "self" || self.is_type_copy(&param.type_) {
            return false;
        }
        if self.count_non_self_params(func) < 2 {
            return false;
        }
        if !self.param_only_used_via_field_or_index_projection(func.body.as_slice(), &param.name) {
            return false;
        }
        // Readonly field-projection operands demote when a sibling stores/moves
        // (`apply_patch_put` value beside `patch_keys.push(key)`).
        if self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
            && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
            && func.parameters.iter().any(|other| {
                other.name != param.name
                    && other.name != "self"
                    && self.param_stored_in_owned_payload(func.body.as_slice(), &other.name)
            })
        {
            return false;
        }
        func.parameters.iter().any(|other| {
            if other.name == param.name || other.name == "self" {
                return false;
            }
            if self.is_type_copy(&other.type_) {
                return false;
            }
            // Completely unused siblings (e.g. unused `name: string` beside readonly
            // `tree.nodes.len()`) are not store/move partners — do not keep the
            // projection param Owned (BT tick_action).
            if !func
                .body
                .iter()
                .any(|stmt| Self::statement_mentions_identifier(stmt, &other.name))
            {
                return false;
            }
            !self.param_only_used_via_field_or_index_projection(func.body.as_slice(), &other.name)
                || self.param_stored_in_owned_payload(func.body.as_slice(), &other.name)
                || self.param_has_field_or_index_move_binding(&other.name)
        })
    }


    pub(in crate::codegen::rust) fn param_only_used_via_field_or_index_projection(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        let mut found = false;
        for stmt in body {
            match self.statement_param_projection_usage(stmt, param_name) {
                ProjectionUsage::None => {}
                ProjectionUsage::FieldOrIndexOnly => found = true,
                ProjectionUsage::BareOrOther => return false,
            }
        }
        found
    }


    /// Like field/index projection, but bare `param` as a call argument is ignored here
    /// (classified separately via `param_call_sites_expect_borrow`). Used so pub Custom
    /// helpers that both read fields and forward into `&T` callees stay demotable.
    pub(in crate::codegen::rust) fn param_non_call_uses_are_field_or_index_only(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let mut found = false;
        for stmt in body {
            match self
                .statement_param_projection_usage_skipping_bare_call_args(stmt, param_name, func)
            {
                ProjectionUsage::None => {}
                ProjectionUsage::FieldOrIndexOnly => found = true,
                ProjectionUsage::BareOrOther => return false,
            }
        }
        found
    }


    fn statement_param_projection_usage_skipping_bare_call_args(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> ProjectionUsage {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self
                .expression_param_projection_usage_skipping_bare_call_args(expr, param_name, func),
            Statement::Return { .. } => ProjectionUsage::None,
            Statement::Let {
                value, else_block, ..
            } => {
                let mut usage = self.expression_param_projection_usage_skipping_bare_call_args(
                    value, param_name, func,
                );
                if let Some(b) = else_block {
                    for s in b {
                        usage = usage.merge(
                            self.statement_param_projection_usage_skipping_bare_call_args(
                                s, param_name, func,
                            ),
                        );
                    }
                }
                usage
            }
            Statement::Assignment { target, value, .. } => self
                .expression_param_projection_usage_skipping_bare_call_args(target, param_name, func)
                .merge(
                    self.expression_param_projection_usage_skipping_bare_call_args(
                        value, param_name, func,
                    ),
                ),
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                let mut usage = self.expression_param_projection_usage_skipping_bare_call_args(
                    condition, param_name, func,
                );
                for s in then_block {
                    usage = usage.merge(
                        self.statement_param_projection_usage_skipping_bare_call_args(
                            s, param_name, func,
                        ),
                    );
                }
                if let Some(b) = else_block {
                    for s in b {
                        usage = usage.merge(
                            self.statement_param_projection_usage_skipping_bare_call_args(
                                s, param_name, func,
                            ),
                        );
                    }
                }
                usage
            }
            Statement::While {
                condition, body, ..
            } => {
                let mut usage = self.expression_param_projection_usage_skipping_bare_call_args(
                    condition, param_name, func,
                );
                for s in body {
                    usage = usage.merge(
                        self.statement_param_projection_usage_skipping_bare_call_args(
                            s, param_name, func,
                        ),
                    );
                }
                usage
            }
            Statement::For { iterable, body, .. } => {
                let mut usage = self.expression_param_projection_usage_skipping_bare_call_args(
                    iterable, param_name, func,
                );
                for s in body {
                    usage = usage.merge(
                        self.statement_param_projection_usage_skipping_bare_call_args(
                            s, param_name, func,
                        ),
                    );
                }
                usage
            }
            Statement::Loop { body, .. } => {
                let mut usage = ProjectionUsage::None;
                for s in body {
                    usage = usage.merge(
                        self.statement_param_projection_usage_skipping_bare_call_args(
                            s, param_name, func,
                        ),
                    );
                }
                usage
            }
            Statement::Match { value, arms, .. } => {
                let mut usage = self.expression_param_projection_usage_skipping_bare_call_args(
                    value, param_name, func,
                );
                for arm in arms {
                    usage = usage.merge(
                        self.expression_param_projection_usage_skipping_bare_call_args(
                            arm.body, param_name, func,
                        ),
                    );
                }
                usage
            }
            Statement::Defer { statement, .. } => self
                .statement_param_projection_usage_skipping_bare_call_args(
                    statement, param_name, func,
                ),
            _ => {
                if Self::statement_mentions_identifier(stmt, param_name) {
                    ProjectionUsage::BareOrOther
                } else {
                    ProjectionUsage::None
                }
            }
        }
    }


    fn expression_param_projection_usage_skipping_bare_call_args(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> ProjectionUsage {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let mut usage = self.expression_param_projection_usage_skipping_bare_call_args(
                    function, param_name, func,
                );
                for (_, arg) in arguments {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                        // Bare call forward — ownership decided by callee signature.
                        continue;
                    }
                    usage = usage.merge(
                        self.expression_param_projection_usage_skipping_bare_call_args(
                            arg, param_name, func,
                        ),
                    );
                }
                usage
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                let mut usage = self.expression_param_projection_usage_skipping_bare_call_args(
                    object, param_name, func,
                );
                for (_, arg) in arguments {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                        continue;
                    }
                    usage = usage.merge(
                        self.expression_param_projection_usage_skipping_bare_call_args(
                            arg, param_name, func,
                        ),
                    );
                }
                usage
            }
            _ => {
                // Reuse the standard projection walk for non-call nodes; bare Identifier
                // outside call args is still BareOrOther.
                let _ = func;
                self.expression_param_projection_usage(expr, param_name)
            }
        }
    }


    /// `param.method()` that returns an owned Custom type consumes the receiver (HTTP
    /// `json_response(resp) { resp.header(...) }`) — not readonly projection demotion.
    pub(in crate::codegen::rust) fn param_only_used_as_owned_custom_method_receiver(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let Some(ret) = func.return_type.as_ref() else {
            return false;
        };
        if !matches!(ret, Type::Custom(_)) {
            return false;
        }
        let mut saw_receiver = false;
        for stmt in body {
            match stmt {
                Statement::Return {
                    value: Some(expr), ..
                }
                | Statement::Expression { expr, .. } => {
                    if !Self::expr_is_direct_method_receiver(expr, param_name) {
                        return false;
                    }
                    saw_receiver = true;
                }
                Statement::Let { value, .. } => {
                    if !Self::expr_is_direct_method_receiver(value, param_name) {
                        return false;
                    }
                    saw_receiver = true;
                }
                _ => {
                    if Self::statement_mentions_identifier(stmt, param_name) {
                        return false;
                    }
                }
            }
        }
        saw_receiver
    }


    fn expr_is_direct_method_receiver(expr: &Expression<'ast>, param_name: &str) -> bool {
        match expr {
            Expression::MethodCall { object, .. } => matches!(
                &**object,
                Expression::Identifier { name, .. } if name == param_name
            ),
            _ => false,
        }
    }


    /// Assignment LHS roots at `param` via field/index (`c.value = …`, `arr[i] = …`).
    pub(super) fn assignment_target_projects_param(target: &Expression<'ast>, param_name: &str) -> bool {
        match target {
            Expression::Identifier { name, .. } => name == param_name,
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                Self::assignment_target_projects_param(object, param_name)
            }
            Expression::Unary {
                op: UnaryOp::Deref,
                operand,
                ..
            } => Self::assignment_target_projects_param(operand, param_name),
            _ => false,
        }
    }


    fn statement_param_projection_usage(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
    ) -> ProjectionUsage {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_param_projection_usage(expr, param_name),
            Statement::Return { .. } => ProjectionUsage::None,
            Statement::Let {
                value, else_block, ..
            } => {
                let mut usage = self.expression_param_projection_usage(value, param_name);
                if let Some(b) = else_block {
                    for s in b {
                        usage = usage.merge(self.statement_param_projection_usage(s, param_name));
                    }
                }
                usage
            }
            Statement::Assignment { target, value, .. } => {
                // Field/index assignment targets (`c.value = …`, `slots[i] = …`) are writes
                // through the param — not readonly projection. Treat as BareOrOther so
                // demotion to shared `&T` cannot fire for mutated formals.
                let target_usage = if Self::assignment_target_projects_param(target, param_name) {
                    ProjectionUsage::BareOrOther
                } else {
                    ProjectionUsage::None
                };
                target_usage.merge(self.expression_param_projection_usage(value, param_name))
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                let mut usage = self.expression_param_projection_usage(condition, param_name);
                for s in then_block {
                    usage = usage.merge(self.statement_param_projection_usage(s, param_name));
                }
                if let Some(b) = else_block {
                    for s in b {
                        usage = usage.merge(self.statement_param_projection_usage(s, param_name));
                    }
                }
                usage
            }
            Statement::While {
                condition, body, ..
            } => {
                let mut usage = self.expression_param_projection_usage(condition, param_name);
                for s in body {
                    usage = usage.merge(self.statement_param_projection_usage(s, param_name));
                }
                usage
            }
            Statement::For { iterable, body, .. } => {
                let mut usage = self.expression_param_projection_usage(iterable, param_name);
                for s in body {
                    usage = usage.merge(self.statement_param_projection_usage(s, param_name));
                }
                usage
            }
            Statement::Loop { body, .. } => {
                let mut usage = ProjectionUsage::None;
                for s in body {
                    usage = usage.merge(self.statement_param_projection_usage(s, param_name));
                }
                usage
            }
            Statement::Match { value, arms, .. } => {
                let mut usage = self.expression_param_projection_usage(value, param_name);
                for arm in arms {
                    usage =
                        usage.merge(self.expression_param_projection_usage(arm.body, param_name));
                }
                usage
            }
            Statement::Defer { statement, .. } => {
                self.statement_param_projection_usage(statement, param_name)
            }
            _ => {
                if Self::statement_mentions_identifier(stmt, param_name) {
                    ProjectionUsage::BareOrOther
                } else {
                    ProjectionUsage::None
                }
            }
        }
    }


    fn expression_param_projection_usage(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> ProjectionUsage {
        match expr {
            Expression::Identifier { name, .. } if name == param_name => {
                ProjectionUsage::BareOrOther
            }
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                if matches!(
                    object,
                    Expression::Identifier { name, .. } if name == param_name
                ) {
                    // `param.field` / `param[i]` — projection root. Nested mentions inside
                    // index expressions are checked separately for Index.
                    if let Expression::Index { index, .. } = expr {
                        self.expression_param_projection_usage(index, param_name)
                            .merge(ProjectionUsage::FieldOrIndexOnly)
                    } else {
                        // Nested field chains (`param.a.b`) and method calls on fields
                        // (`param.a.len()`) are still field-projection-only.
                        ProjectionUsage::FieldOrIndexOnly
                    }
                } else {
                    let mut usage = self.expression_param_projection_usage(object, param_name);
                    if let Expression::Index { index, .. } = expr {
                        usage =
                            usage.merge(self.expression_param_projection_usage(index, param_name));
                    }
                    usage
                }
            }
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                // Direct `param.method()` is projection-like for borrow demotion.
                // Readonly `param.field.method()` (`value.data.len()`) is still projection;
                // mutating dispatch (`deps.writer.write`) keeps owned formals.
                let mut usage = if Self::expr_is_field_or_index_of_param(object, param_name) {
                    let receiver = self.infer_type_name(object);
                    if crate::codegen::rust::stdlib_method_traits::is_known_readonly_qualified(
                        method,
                        receiver.as_deref(),
                        &self.signature_registry,
                    ) {
                        ProjectionUsage::FieldOrIndexOnly
                    } else {
                        ProjectionUsage::BareOrOther
                    }
                } else if matches!(
                    object,
                    Expression::Identifier { name, .. } if name == param_name
                ) {
                    ProjectionUsage::FieldOrIndexOnly
                } else {
                    self.expression_param_projection_usage(object, param_name)
                };
                for (_, arg) in arguments {
                    usage = usage.merge(self.expression_field_arg_usage(arg, param_name));
                }
                usage
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let mut usage = self.expression_param_projection_usage(function, param_name);
                for (_, arg) in arguments {
                    usage = usage.merge(self.expression_field_arg_usage(arg, param_name));
                }
                usage
            }
            Expression::Binary {
                left, right, op, ..
            } => {
                let is_add = matches!(op, crate::parser::BinaryOp::Add);
                self.expression_binary_operand_projection_usage(left, param_name, is_add)
                    .merge(
                        self.expression_binary_operand_projection_usage(right, param_name, is_add),
                    )
            }
            Expression::Unary { operand, .. } => {
                self.expression_param_projection_usage(operand, param_name)
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                let mut usage = ProjectionUsage::None;
                for elem in elements {
                    usage = usage.merge(self.expression_param_projection_usage(elem, param_name));
                }
                usage
            }
            Expression::Block { statements, .. } => {
                let mut usage = ProjectionUsage::None;
                for s in statements {
                    usage = usage.merge(self.statement_param_projection_usage(s, param_name));
                }
                usage
            }
            Expression::StructLiteral { fields, .. } => {
                let mut usage = ProjectionUsage::None;
                for (_, value) in fields {
                    // Field values in struct literals are moves into owned payload.
                    usage = usage.merge(self.expression_field_arg_usage(value, param_name));
                }
                usage
            }
            _ => {
                if Self::expression_mentions_identifier(expr, param_name) {
                    ProjectionUsage::BareOrOther
                } else {
                    ProjectionUsage::None
                }
            }
        }
    }


    /// Call/struct args: a bare `param.field` is a field *move*, not a readonly projection.
    fn expression_field_arg_usage(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> ProjectionUsage {
        match expr {
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. }
                if matches!(
                    object,
                    Expression::Identifier { name, .. } if name == param_name
                ) =>
            {
                ProjectionUsage::BareOrOther
            }
            Expression::FieldAccess { object, .. } => {
                // Nested `param.a.b` as a moved arg is still a move of projected data.
                if Self::expression_mentions_identifier(object, param_name) {
                    ProjectionUsage::BareOrOther
                } else {
                    self.expression_param_projection_usage(expr, param_name)
                }
            }
            _ => self.expression_param_projection_usage(expr, param_name),
        }
    }


    /// Binary operands: a bare `param.field` fed into `+` (string concat) escapes as an
    /// owned value — not readonly projection demotion. Numeric ops on Copy fields stay
    /// FieldOrIndexOnly via the normal projection walk (`a.x - b.x` → `&Body`).
    fn expression_binary_operand_projection_usage(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        is_add: bool,
    ) -> ProjectionUsage {
        if is_add {
            match expr {
                Expression::FieldAccess { object, .. } | Expression::Index { object, .. }
                    if matches!(
                        object,
                        Expression::Identifier { name, .. } if name == param_name
                    ) =>
                {
                    return ProjectionUsage::BareOrOther;
                }
                Expression::FieldAccess { object, .. } | Expression::Index { object, .. }
                    if Self::expression_mentions_identifier(object, param_name) =>
                {
                    return ProjectionUsage::BareOrOther;
                }
                _ => {}
            }
        }
        self.expression_param_projection_usage(expr, param_name)
    }

    pub(in crate::codegen::rust) fn param_has_use_outside_call_arguments(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        for stmt in body {
            if self.statement_has_use_outside_call_arguments(stmt, param_name, func) {
                return true;
            }
        }
        false
    }


    fn statement_has_use_outside_call_arguments(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_has_use_outside_call_arguments(expr, param_name, func, false),
            Statement::Return { .. } => false,
            Statement::If {
                then_block,
                else_block,
                condition,
                ..
            } => {
                self.expression_has_use_outside_call_arguments(condition, param_name, func, false)
                    || self.param_has_use_outside_call_arguments(
                        then_block.as_slice(),
                        param_name,
                        func,
                    )
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_use_outside_call_arguments(b.as_slice(), param_name, func)
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_has_use_outside_call_arguments(condition, param_name, func, false)
                    || self.param_has_use_outside_call_arguments(body.as_slice(), param_name, func)
            }
            Statement::For { body, iterable, .. } => {
                self.expression_has_use_outside_call_arguments(iterable, param_name, func, false)
                    || self.param_has_use_outside_call_arguments(body.as_slice(), param_name, func)
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_has_use_outside_call_arguments(value, param_name, func, false)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_has_use_outside_call_arguments(b.as_slice(), param_name, func)
                    })
            }
            Statement::Match { value, arms, .. } => {
                self.expression_has_use_outside_call_arguments(value, param_name, func, false)
                    || arms.iter().any(|arm| {
                        self.expression_has_use_outside_call_arguments(
                            arm.body, param_name, func, false,
                        )
                    })
            }
            Statement::Loop { body, .. } => {
                self.param_has_use_outside_call_arguments(body.as_slice(), param_name, func)
            }
            Statement::Assignment { value, .. } => {
                self.expression_has_use_outside_call_arguments(value, param_name, func, false)
            }
            _ => false,
        }
    }


    fn expression_has_use_outside_call_arguments(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        in_call_argument: bool,
    ) -> bool {
        match expr {
            Expression::Identifier { name, .. } if name == param_name => !in_call_argument,
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expression_has_use_outside_call_arguments(object, param_name, func, false)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_has_use_outside_call_arguments(arg, param_name, func, true)
                    })
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_has_use_outside_call_arguments(function, param_name, func, false)
                    || arguments.iter().any(|(_, arg)| {
                        self.expression_has_use_outside_call_arguments(arg, param_name, func, true)
                    })
            }
            Expression::Binary { left, right, .. } => {
                self.expression_has_use_outside_call_arguments(
                    left,
                    param_name,
                    func,
                    in_call_argument,
                ) || self.expression_has_use_outside_call_arguments(
                    right,
                    param_name,
                    func,
                    in_call_argument,
                )
            }
            Expression::Unary { operand, .. } => self.expression_has_use_outside_call_arguments(
                operand,
                param_name,
                func,
                in_call_argument,
            ),
            Expression::FieldAccess { object, .. } => self
                .expression_has_use_outside_call_arguments(
                    object,
                    param_name,
                    func,
                    in_call_argument,
                ),
            Expression::Index { object, index, .. } => {
                self.expression_has_use_outside_call_arguments(
                    object,
                    param_name,
                    func,
                    in_call_argument,
                ) || self.expression_has_use_outside_call_arguments(
                    index,
                    param_name,
                    func,
                    in_call_argument,
                )
            }
            Expression::Block { statements, .. } => {
                self.param_has_use_outside_call_arguments(statements.as_slice(), param_name, func)
            }
            Expression::Tuple { elements, .. } => elements.iter().any(|elem| {
                self.expression_has_use_outside_call_arguments(
                    elem,
                    param_name,
                    func,
                    in_call_argument,
                )
            }),
            _ => false,
        }
    }
}
