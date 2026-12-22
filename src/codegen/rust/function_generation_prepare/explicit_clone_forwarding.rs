//! Explicit user clones of a parameter and the callee contracts those clones forward to.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    // Explicit WJ `.clone()` on `param` at any call site (outer-formal guard).
    ///
    // Must walk `if`/`while`/`for`/`match`: clones often sit in conditions and
    /// loop bodies — skipping those demoted `&str` while still emitting `.clone()` → E0308.
    pub(in crate::codegen::rust) fn param_used_via_explicit_user_clone(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        let mut found = false;
        for stmt in body {
            self.statement_visit_explicit_user_clone_of_param(stmt, param_name, &mut found);
            if found {
                break;
            }
        }
        found
    }


    fn statement_visit_explicit_user_clone_of_param(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
        found: &mut bool,
    ) {
        if *found {
            return;
        }
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            }
            | Statement::Assignment { value: expr, .. } => {
                self.expression_visit_explicit_user_clone_of_param(expr, param_name, found);
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_visit_explicit_user_clone_of_param(value, param_name, found);
                if let Some(block) = else_block {
                    for s in block {
                        self.statement_visit_explicit_user_clone_of_param(s, param_name, found);
                    }
                }
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.expression_visit_explicit_user_clone_of_param(condition, param_name, found);
                for s in then_block {
                    self.statement_visit_explicit_user_clone_of_param(s, param_name, found);
                }
                if let Some(block) = else_block {
                    for s in block {
                        self.statement_visit_explicit_user_clone_of_param(s, param_name, found);
                    }
                }
            }
            Statement::While {
                condition, body, ..
            } => {
                self.expression_visit_explicit_user_clone_of_param(condition, param_name, found);
                for s in body {
                    self.statement_visit_explicit_user_clone_of_param(s, param_name, found);
                }
            }
            Statement::For { iterable, body, .. } => {
                self.expression_visit_explicit_user_clone_of_param(iterable, param_name, found);
                for s in body {
                    self.statement_visit_explicit_user_clone_of_param(s, param_name, found);
                }
            }
            Statement::Match { value, arms, .. } => {
                self.expression_visit_explicit_user_clone_of_param(value, param_name, found);
                for arm in arms {
                    self.expression_visit_explicit_user_clone_of_param(
                        arm.body, param_name, found,
                    );
                }
            }
            Statement::Loop { body, .. } => {
                for s in body {
                    self.statement_visit_explicit_user_clone_of_param(s, param_name, found);
                }
            }
            Statement::Return { value: None, .. } => {}
            _ => {}
        }
    }


    fn expression_visit_explicit_user_clone_of_param(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        found: &mut bool,
    ) {
        if *found {
            return;
        }
        if crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(expr)
            && crate::codegen::rust::expression_helpers::explicit_user_clone_binding_name(expr)
                == Some(param_name)
        {
            *found = true;
            return;
        }
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_visit_explicit_user_clone_of_param(function, param_name, found);
                for (_, arg) in arguments {
                    self.expression_visit_explicit_user_clone_of_param(arg, param_name, found);
                }
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expression_visit_explicit_user_clone_of_param(object, param_name, found);
                for (_, arg) in arguments {
                    self.expression_visit_explicit_user_clone_of_param(arg, param_name, found);
                }
            }
            Expression::FieldAccess { object, .. } => {
                self.expression_visit_explicit_user_clone_of_param(object, param_name, found);
            }
            Expression::Index { object, index, .. } => {
                self.expression_visit_explicit_user_clone_of_param(object, param_name, found);
                self.expression_visit_explicit_user_clone_of_param(index, param_name, found);
            }
            Expression::Binary { left, right, .. } => {
                self.expression_visit_explicit_user_clone_of_param(left, param_name, found);
                self.expression_visit_explicit_user_clone_of_param(right, param_name, found);
            }
            Expression::Unary { operand, .. }
            | Expression::Cast { expr: operand, .. }
            | Expression::TryOp { expr: operand, .. }
            | Expression::Await { expr: operand, .. }
            | Expression::AsyncCall { expr: operand, .. }
            | Expression::SpawnCall { expr: operand, .. }
            | Expression::Scope { body: operand, .. } => {
                self.expression_visit_explicit_user_clone_of_param(operand, param_name, found);
            }
            Expression::Select { arms, .. } => {
                for a in arms {
                    if let Some(s) = a.source {
                        self.expression_visit_explicit_user_clone_of_param(s, param_name, found);
                    }
                    self.expression_visit_explicit_user_clone_of_param(a.body, param_name, found);
                }
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                for e in elements {
                    self.expression_visit_explicit_user_clone_of_param(e, param_name, found);
                }
            }
            Expression::StructLiteral { fields, .. } => {
                for (_, e) in fields {
                    self.expression_visit_explicit_user_clone_of_param(e, param_name, found);
                }
            }
            Expression::MapLiteral { pairs, .. } => {
                for (k, v) in pairs {
                    self.expression_visit_explicit_user_clone_of_param(k, param_name, found);
                    self.expression_visit_explicit_user_clone_of_param(v, param_name, found);
                }
            }
            Expression::Range { start, end, .. } => {
                self.expression_visit_explicit_user_clone_of_param(start, param_name, found);
                self.expression_visit_explicit_user_clone_of_param(end, param_name, found);
            }
            Expression::Closure { body, .. } => {
                self.expression_visit_explicit_user_clone_of_param(body, param_name, found);
            }
            Expression::MacroInvocation { args, .. } => {
                for e in args {
                    self.expression_visit_explicit_user_clone_of_param(e, param_name, found);
                }
            }
            Expression::Block { statements, .. } => {
                for stmt in statements {
                    self.statement_visit_explicit_user_clone_of_param(stmt, param_name, found);
                }
            }
            _ => {}
        }
    }


    // `let mut param = param` rebind before mut-callee bare pass (batch_mut).
    pub(in crate::codegen::rust) fn param_rebound_as_mutable_local(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter().any(|stmt| {
            let Statement::Let {
                pattern,
                value,
                mutable,
                ..
            } = stmt
            else {
                return false;
            };
            let pattern_binds_param = matches!(
                pattern,
                Pattern::Identifier(name) if name == param_name
            ) || matches!(
                pattern,
                Pattern::MutBinding(name) if name == param_name
            );
            let is_mut_binding = *mutable || matches!(pattern, Pattern::MutBinding(_));
            is_mut_binding
                && pattern_binds_param
                && matches!(value, Expression::Identifier { name, .. } if name == param_name)
        })
    }


    // Explicit WJ `.clone()` forwards into callees that still emit owned formals.
    pub(in crate::codegen::rust) fn param_explicit_clone_forwards_to_undemoted_owned_wj_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let mut saw_clone_site = false;
        let mut all_owned_targets = true;
        let mut check_expr = |expr: &Expression<'ast>| {
            self.expression_check_explicit_clone_owned_forward(
                expr,
                param_name,
                func,
                &mut saw_clone_site,
                &mut all_owned_targets,
            );
        };
        for stmt in body {
            match stmt {
                Statement::Expression { expr, .. }
                | Statement::Return {
                    value: Some(expr), ..
                } => check_expr(expr),
                Statement::Let { value, .. } => check_expr(value),
                _ => {}
            }
        }
        saw_clone_site && all_owned_targets
    }


    // Explicit WJ `.clone()` into demoted `&T` / `&mut T` callees keeps caller owned.
    pub(in crate::codegen::rust) fn param_explicit_clone_forwards_to_demoted_borrow_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let mut saw_clone_site = false;
        let mut all_demoted_borrow = true;
        let mut check_expr = |expr: &Expression<'ast>| {
            self.expression_check_explicit_clone_demoted_borrow_forward(
                expr,
                param_name,
                func,
                &mut saw_clone_site,
                &mut all_demoted_borrow,
            );
        };
        for stmt in body {
            match stmt {
                Statement::Expression { expr, .. }
                | Statement::Return {
                    value: Some(expr), ..
                } => check_expr(expr),
                Statement::Let { value, .. } => check_expr(value),
                _ => {}
            }
        }
        saw_clone_site && all_demoted_borrow
    }


    // Explicit `.clone()` into demoted `&mut T` callees needs `mut` on the owned formal.
    pub(in crate::codegen::rust) fn param_explicit_clone_targets_mut_borrow_callee(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let mut saw_clone_site = false;
        let mut all_mut_targets = true;
        for stmt in body {
            self.statement_check_explicit_clone_mut_borrow_forward(
                stmt,
                param_name,
                func,
                &mut saw_clone_site,
                &mut all_mut_targets,
            );
        }
        saw_clone_site && all_mut_targets
    }


    fn statement_check_explicit_clone_mut_borrow_forward(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        saw_clone_site: &mut bool,
        all_mut_targets: &mut bool,
    ) {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            }
            | Statement::Assignment { value: expr, .. } => {
                self.expression_check_explicit_clone_mut_borrow_forward(
                    expr,
                    param_name,
                    func,
                    saw_clone_site,
                    all_mut_targets,
                );
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_check_explicit_clone_mut_borrow_forward(
                    value,
                    param_name,
                    func,
                    saw_clone_site,
                    all_mut_targets,
                );
                if let Some(block) = else_block {
                    for s in block {
                        self.statement_check_explicit_clone_mut_borrow_forward(
                            s,
                            param_name,
                            func,
                            saw_clone_site,
                            all_mut_targets,
                        );
                    }
                }
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.expression_check_explicit_clone_mut_borrow_forward(
                    condition,
                    param_name,
                    func,
                    saw_clone_site,
                    all_mut_targets,
                );
                for s in then_block {
                    self.statement_check_explicit_clone_mut_borrow_forward(
                        s,
                        param_name,
                        func,
                        saw_clone_site,
                        all_mut_targets,
                    );
                }
                if let Some(block) = else_block {
                    for s in block {
                        self.statement_check_explicit_clone_mut_borrow_forward(
                            s,
                            param_name,
                            func,
                            saw_clone_site,
                            all_mut_targets,
                        );
                    }
                }
            }
            Statement::While {
                condition, body, ..
            } => {
                self.expression_check_explicit_clone_mut_borrow_forward(
                    condition,
                    param_name,
                    func,
                    saw_clone_site,
                    all_mut_targets,
                );
                for s in body {
                    self.statement_check_explicit_clone_mut_borrow_forward(
                        s,
                        param_name,
                        func,
                        saw_clone_site,
                        all_mut_targets,
                    );
                }
            }
            Statement::For { iterable, body, .. } => {
                self.expression_check_explicit_clone_mut_borrow_forward(
                    iterable,
                    param_name,
                    func,
                    saw_clone_site,
                    all_mut_targets,
                );
                for s in body {
                    self.statement_check_explicit_clone_mut_borrow_forward(
                        s,
                        param_name,
                        func,
                        saw_clone_site,
                        all_mut_targets,
                    );
                }
            }
            Statement::Match { value, arms, .. } => {
                self.expression_check_explicit_clone_mut_borrow_forward(
                    value,
                    param_name,
                    func,
                    saw_clone_site,
                    all_mut_targets,
                );
                for arm in arms {
                    if let Expression::Block { statements, .. } = arm.body {
                        for s in statements {
                            self.statement_check_explicit_clone_mut_borrow_forward(
                                s,
                                param_name,
                                func,
                                saw_clone_site,
                                all_mut_targets,
                            );
                        }
                    } else {
                        self.expression_check_explicit_clone_mut_borrow_forward(
                            arm.body,
                            param_name,
                            func,
                            saw_clone_site,
                            all_mut_targets,
                        );
                    }
                }
            }
            Statement::Loop { body, .. } => {
                for s in body {
                    self.statement_check_explicit_clone_mut_borrow_forward(
                        s,
                        param_name,
                        func,
                        saw_clone_site,
                        all_mut_targets,
                    );
                }
            }
            _ => {}
        }
    }


    fn callee_arg_is_demoted_mut_borrow_contract(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        pidx: usize,
    ) -> bool {
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return false;
        }
        matches!(
            sig.param_types.get(pidx),
            Some(crate::parser::Type::MutableReference(_))
        ) || matches!(
            sig.param_ownership.get(pidx),
            Some(crate::analyzer::OwnershipMode::MutBorrowed)
        )
    }


    fn expression_check_explicit_clone_mut_borrow_forward(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        saw_clone_site: &mut bool,
        all_mut_targets: &mut bool,
    ) {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let call_arg_count = arguments.len();
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg)
                        || crate::codegen::rust::expression_helpers::explicit_user_clone_binding_name(arg)
                            != Some(param_name)
                    {
                        continue;
                    }
                    let Some(sig) = self
                        .resolve_free_call_signature(function, Some(call_arg_count))
                        .and_then(|local| {
                            let callee_name =
                                crate::codegen::rust::ast_utilities::extract_function_name(
                                    function,
                                );
                            self.refresh_call_site_signature_for_arg(Some(local), &callee_name, i)
                        })
                        .or_else(|| self.global_free_call_signature_fallback(function))
                    else {
                        *all_mut_targets = false;
                        continue;
                    };
                    *saw_clone_site = true;
                    let pidx = sig.arg_param_index(i);
                    if !self.callee_arg_is_demoted_mut_borrow_contract(&sig, pidx) {
                        *all_mut_targets = false;
                    }
                }
            }
            Expression::Block { statements, .. } => {
                for stmt in statements {
                    if let Statement::Expression { expr, .. }
                    | Statement::Return {
                        value: Some(expr), ..
                    } = stmt
                    {
                        self.expression_check_explicit_clone_mut_borrow_forward(
                            expr,
                            param_name,
                            func,
                            saw_clone_site,
                            all_mut_targets,
                        );
                    }
                }
            }
            _ => {}
        }
    }


    fn callee_arg_is_demoted_borrow_contract(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        pidx: usize,
    ) -> bool {
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return false;
        }
        if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx) {
            return true;
        }
        matches!(
            sig.param_types.get(pidx),
            Some(crate::parser::Type::MutableReference(_))
        ) || matches!(
            sig.param_ownership.get(pidx),
            Some(
                crate::analyzer::OwnershipMode::MutBorrowed
                    | crate::analyzer::OwnershipMode::Borrowed
            )
        )
    }


    fn expression_check_explicit_clone_demoted_borrow_forward(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        saw_clone_site: &mut bool,
        all_demoted_borrow: &mut bool,
    ) {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let call_arg_count = arguments.len();
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg)
                        || crate::codegen::rust::expression_helpers::explicit_user_clone_binding_name(arg)
                            != Some(param_name)
                    {
                        continue;
                    }
                    let Some(sig) = self
                        .resolve_free_call_signature(function, Some(call_arg_count))
                        .and_then(|local| {
                            let callee_name =
                                crate::codegen::rust::ast_utilities::extract_function_name(
                                    function,
                                );
                            self.refresh_call_site_signature_for_arg(Some(local), &callee_name, i)
                        })
                        .or_else(|| self.global_free_call_signature_fallback(function))
                    else {
                        *all_demoted_borrow = false;
                        continue;
                    };
                    *saw_clone_site = true;
                    let pidx = sig.arg_param_index(i);
                    if !self.callee_arg_is_demoted_borrow_contract(&sig, pidx) {
                        *all_demoted_borrow = false;
                    }
                }
            }
            Expression::Block { statements, .. } => {
                for stmt in statements {
                    if let Statement::Expression { expr, .. }
                    | Statement::Return {
                        value: Some(expr), ..
                    } = stmt
                    {
                        self.expression_check_explicit_clone_demoted_borrow_forward(
                            expr,
                            param_name,
                            func,
                            saw_clone_site,
                            all_demoted_borrow,
                        );
                    }
                }
            }
            _ => {}
        }
    }


    fn expression_check_explicit_clone_owned_forward(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
        saw_clone_site: &mut bool,
        all_owned_targets: &mut bool,
    ) {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                if let Expression::Identifier { name: callee, .. } = function {
                    for (i, (_, arg)) in arguments.iter().enumerate() {
                        if !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg)
                            || crate::codegen::rust::expression_helpers::explicit_user_clone_binding_name(arg)
                                != Some(param_name)
                        {
                            continue;
                        }
                        let ast_owned_text =
                            self.free_function_ast_arg_is_owned_wj_formal(callee.as_str(), i);
                        if ast_owned_text {
                            *saw_clone_site = true;
                            continue;
                        }
                    }
                }
                let call_arg_count = arguments.len();
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg)
                        || crate::codegen::rust::expression_helpers::explicit_user_clone_binding_name(arg)
                            != Some(param_name)
                    {
                        continue;
                    }
                    if let Expression::Identifier { name: callee, .. } = function {
                        let ast_owned_text =
                            self.free_function_ast_arg_is_owned_wj_formal(callee.as_str(), i);
                        if ast_owned_text {
                            *saw_clone_site = true;
                            continue;
                        }
                    }
                    let Some(sig) = self
                        .resolve_free_call_signature(function, Some(call_arg_count))
                        .or_else(|| self.global_free_call_signature_fallback(function))
                    else {
                        *all_owned_targets = false;
                        continue;
                    };
                    *saw_clone_site = true;
                    let pidx = sig.arg_param_index(i);
                    if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx)
                    {
                        *all_owned_targets = false;
                        continue;
                    }
                    if !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, pidx,
                    ) && !crate::ir::signature_bridge::call_site_expects_owned_pass(&sig, pidx)
                    {
                        *all_owned_targets = false;
                    }
                }
            }
            Expression::Block { statements, .. } => {
                for stmt in statements {
                    if let Statement::Expression { expr, .. }
                    | Statement::Return {
                        value: Some(expr), ..
                    } = stmt
                    {
                        self.expression_check_explicit_clone_owned_forward(
                            expr,
                            param_name,
                            func,
                            saw_clone_site,
                            all_owned_targets,
                        );
                    }
                }
            }
            _ => {}
        }
    }
}
