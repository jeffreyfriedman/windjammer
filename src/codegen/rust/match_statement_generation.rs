//! Match statement generation
//!
//! Handles code generation for match expressions including:
//! - Pattern matching with exhaustiveness
//! - Guard clauses
//! - Arm generation with proper scoping
//! - Reference vs owned scrutinee handling
//! - Option pattern special casing

use crate::parser::*;

use super::{pattern_analysis, string_utilities, CodeGenerator};

impl<'ast> CodeGenerator<'ast> {
    /// Scrutinee text: `text.clone().as_str()` over an owned `String` keeps its `&str` borrow when the arms
    /// are string literals (the clone is only there to satisfy ownership).
    fn generate_match_scrutinee_expr(&mut self, value: &'ast Expression<'ast>, arms: &[MatchArm<'ast>]) -> String {
        // `match (method, path) { ("GET", "/x") => .. }`: the columns that literal text patterns test are
        // compared as `&str` (an owned `String` column cannot match a string literal pattern)
        if let Expression::Tuple { elements, .. } = value {
            let text_column = |i: usize| arms.iter().any(|a| matches!(&a.pattern, Pattern::Tuple(ps) if ps.get(i).is_some_and(Self::pattern_has_str_literal)));
            if (0..elements.len()).any(text_column) {
                let parts: Vec<String> = elements
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let s = self.generate_expression(e);
                        if text_column(i) && !s.starts_with('&') { format!("&*{s}") } else { s }
                    })
                    .collect();
                return format!("({})", parts.join(", "));
            }
        }
        if let Expression::MethodCall { object, method, arguments, .. } = value {
            if method == "as_str" && arguments.is_empty() && arms.iter().any(|a| Self::pattern_has_str_literal(&a.pattern)) {
                let base = self.generate_expression(object);
                let base = base.strip_suffix(".clone()").unwrap_or(&base);
                return format!("{base}.as_str()");
            }
        }
        self.generate_expression(value)
    }

    /// A string-literal pattern (possibly inside an or-pattern).
    fn pattern_has_str_literal(p: &Pattern<'_>) -> bool {
        match p {
            Pattern::Literal(crate::parser::Literal::String(_)) => true,
            Pattern::Or(ps) => ps.iter().any(Self::pattern_has_str_literal),
            _ => false,
        }
    }

    /// P3.642: walk nested `Match` / `Let` / `If` / loops — export nests
    /// `decode_store(snapshot)` under `match todos_to_json` inside the Ok arm;
    /// skipping those stmts left first-use move + late `.clone()` (E0382).
    fn match_arm_body_uses_binding(body: &Expression, name: &str) -> bool {
        match body {
            Expression::Block { statements, .. } => statements
                .iter()
                .any(|s| Self::match_arm_statement_uses_binding(s, name)),
            Expression::Identifier { name: id, .. } => id == name,
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                Self::match_arm_body_uses_binding(function, name)
                    || arguments
                        .iter()
                        .any(|(_, a)| Self::match_arm_body_uses_binding(a, name))
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                Self::match_arm_body_uses_binding(object, name)
                    || arguments
                        .iter()
                        .any(|(_, a)| Self::match_arm_body_uses_binding(a, name))
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements
                .iter()
                .any(|e| Self::match_arm_body_uses_binding(e, name)),
            Expression::Binary { left, right, .. }
            | Expression::Range {
                start: left,
                end: right,
                ..
            } => {
                Self::match_arm_body_uses_binding(left, name)
                    || Self::match_arm_body_uses_binding(right, name)
            }
            Expression::Unary { operand, .. } => Self::match_arm_body_uses_binding(operand, name),
            Expression::FieldAccess { object, .. } => {
                Self::match_arm_body_uses_binding(object, name)
            }
            Expression::Index { object, index, .. } => {
                Self::match_arm_body_uses_binding(object, name)
                    || Self::match_arm_body_uses_binding(index, name)
            }
            Expression::StructLiteral { fields, .. } => fields
                .iter()
                .any(|(_, e)| Self::match_arm_body_uses_binding(e, name)),
            Expression::MapLiteral { pairs, .. } => pairs.iter().any(|(k, v)| {
                Self::match_arm_body_uses_binding(k, name)
                    || Self::match_arm_body_uses_binding(v, name)
            }),
            Expression::Closure { body, .. } => Self::match_arm_body_uses_binding(body, name),
            Expression::Cast { expr, .. }
            | Expression::TryOp { expr, .. }
            | Expression::Await { expr, .. }
            | Expression::AsyncCall { expr, .. }
            | Expression::SpawnCall { expr, .. }
            | Expression::Scope { body: expr, .. } => {
                Self::match_arm_body_uses_binding(expr, name)
            }
            Expression::Select { arms, .. } => arms.iter().any(|a| {
                a.source.is_some_and(|s| Self::match_arm_body_uses_binding(s, name))
                    || Self::match_arm_body_uses_binding(a.body, name)
            }),
            Expression::MacroInvocation { args, .. } => args
                .iter()
                .any(|e| Self::match_arm_body_uses_binding(e, name)),
            Expression::Literal { .. } => false,
        }
    }

    fn match_arm_statement_uses_binding(stmt: &Statement, name: &str) -> bool {
        match stmt {
            Statement::Return { value: Some(e), .. }
            | Statement::Expression { expr: e, .. }
            | Statement::Const { value: e, .. }
            | Statement::Static { value: e, .. } => Self::match_arm_body_uses_binding(e, name),
            Statement::Let {
                value, else_block, ..
            } => {
                Self::match_arm_body_uses_binding(value, name)
                    || else_block.as_ref().is_some_and(|stmts| {
                        stmts
                            .iter()
                            .any(|s| Self::match_arm_statement_uses_binding(s, name))
                    })
            }
            Statement::Assignment { target, value, .. } => {
                Self::match_arm_body_uses_binding(target, name)
                    || Self::match_arm_body_uses_binding(value, name)
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                Self::match_arm_body_uses_binding(condition, name)
                    || then_block
                        .iter()
                        .any(|s| Self::match_arm_statement_uses_binding(s, name))
                    || else_block.as_ref().is_some_and(|stmts| {
                        stmts
                            .iter()
                            .any(|s| Self::match_arm_statement_uses_binding(s, name))
                    })
            }
            Statement::Match { value, arms, .. } => {
                Self::match_arm_body_uses_binding(value, name)
                    || arms.iter().any(|arm| {
                        arm.guard
                            .is_some_and(|g| Self::match_arm_body_uses_binding(g, name))
                            || Self::match_arm_body_uses_binding(arm.body, name)
                    })
            }
            Statement::For { iterable, body, .. }
            | Statement::While {
                condition: iterable,
                body,
                ..
            } => {
                Self::match_arm_body_uses_binding(iterable, name)
                    || body
                        .iter()
                        .any(|s| Self::match_arm_statement_uses_binding(s, name))
            }
            Statement::Loop { body, .. } => body
                .iter()
                .any(|s| Self::match_arm_statement_uses_binding(s, name)),
            Statement::Defer { statement, .. } => {
                Self::match_arm_statement_uses_binding(statement, name)
            }
            _ => false,
        }
    }

    pub(in crate::codegen::rust) fn apply_match_scrutinee_move_clone_if_needed(
        &self,
        mut value_str: String,
        value: &Expression,
        arms: &[crate::parser::MatchArm],
    ) -> String {
        let patch_match_scrutinee_call_args =
            |value_str: &mut String,
             arguments: &[(Option<String>, &Expression)],
             callee: Option<&str>,
             is_method: bool| {
                for (i, (_label, arg)) in arguments.iter().enumerate() {
                    let Expression::Identifier { name, .. } = arg else {
                        continue;
                    };
                    let arm_reuses = arms
                        .iter()
                        .any(|arm| Self::match_arm_body_uses_binding(arm.body, name));
                    let analysis_wants = self
                        .auto_clone_analysis
                        .as_ref()
                        .is_some_and(|a| a.needs_clone(name, self.current_statement_idx).is_some());
                    let callee_shared = if is_method {
                        false
                    } else {
                        callee.is_some_and(|c| {
                            self.preregistered_free_call_arg_expects_borrow(c, i)
                                || self.callee_arg_expects_borrow_at_call(c, i)
                        })
                    };
                    if (arm_reuses || analysis_wants)
                        && !value_str.contains(&format!("{name}.clone()"))
                        && !self.binding_is_runtime_non_clone(name)
                        && !self.ident_skips_auto_clone_as_copy(name, arg)
                        && !callee_shared
                        && !value_str.contains(&format!("&{name}"))
                        && !value_str.contains(&format!("&mut {name}"))
                    {
                        *value_str = string_utilities::replace_ident_token(
                            value_str,
                            name,
                            &format!("{name}.clone()"),
                        );
                    }
                }
            };
        if let Expression::Call {
            function,
            arguments,
            ..
        } = value
        {
            let callee = match function {
                Expression::Identifier { name, .. } => Some(name.as_str()),
                _ => None,
            };
            patch_match_scrutinee_call_args(&mut value_str, arguments, callee, false);
        } else if let Expression::MethodCall { arguments, .. } = value {
            patch_match_scrutinee_call_args(&mut value_str, arguments, None, true);
        }
        value_str
    }

    /// The match is the value of the function: its arms are tail values, not statements. Read before anything else
    /// generates nested blocks (they overwrite the flag).
    fn match_is_function_value(&self) -> bool {
        self.current_is_last_statement && self.in_function_body && !self.in_void_block && self.current_function_return_type.is_some()
    }

    /// A field is a place of its own type, and so is an element (`toks[i]`), unless it is a reference.
    fn is_place_of_its_own_type(&self, value: &Expression<'ast>) -> bool {
        match value {
            Expression::FieldAccess { .. } => true,
            Expression::Index { .. } => !matches!(self.infer_expression_type(value), Some(Type::Reference(_) | Type::MutableReference(_))),
            _ => false,
        }
    }

    /// Generate code for a match statement
    #[allow(clippy::too_many_lines)]
    pub(in crate::codegen::rust) fn generate_match_statement(
        &mut self,
        value: &'ast Expression<'ast>,
        arms: &[crate::parser::MatchArm<'ast>],
    ) -> String {
        let value_tail = self.match_is_function_value();
        // TDD FIX: Optimize boolean match expressions to matches! macro
        if arms.len() == 2 && arms[0].guard.is_none() && arms[1].guard.is_none() {
            let arm0_is_true = matches!(
                arms[0].body,
                Expression::Literal {
                    value: Literal::Bool(true),
                    ..
                }
            );
            let arm0_is_false = matches!(
                arms[0].body,
                Expression::Literal {
                    value: Literal::Bool(false),
                    ..
                }
            );
            let arm1_is_true = matches!(
                arms[1].body,
                Expression::Literal {
                    value: Literal::Bool(true),
                    ..
                }
            );
            let arm1_is_false = matches!(
                arms[1].body,
                Expression::Literal {
                    value: Literal::Bool(false),
                    ..
                }
            );

            if arm0_is_true && arm1_is_false {
                let value_str = self.generate_boolean_matches_scrutinee(value, arms);
                let scrutinee_ty = self.infer_expression_type(value);
                let pattern_str =
                    self.generate_pattern_with_scrutinee(&arms[0].pattern, scrutinee_ty.as_ref());
                let mut output = self.indent();
                output.push_str(&format!("matches!({}, {})\n", value_str, pattern_str));
                return output;
            }

            if arm0_is_false && arm1_is_true {
                let value_str = self.generate_boolean_matches_scrutinee(value, arms);
                let scrutinee_ty = self.infer_expression_type(value);
                let pattern_str =
                    self.generate_pattern_with_scrutinee(&arms[0].pattern, scrutinee_ty.as_ref());
                let mut output = self.indent();
                output.push_str(&format!("!matches!({}, {})\n", value_str, pattern_str));
                return output;
            }
        }

        // TDD FIX: Detect `if let` pattern and generate `if let` instead of `match`
        // Guards require full `match` syntax (if-let doesn't support guards in Rust)
        if arms.len() == 2
            && matches!(arms[1].pattern, Pattern::Wildcard)
            && arms[1].guard.is_none()
            && arms[0].guard.is_none()
        {
            let wildcard_body_is_empty = if let Expression::Block { statements, .. } = arms[1].body
            {
                statements.is_empty()
            } else {
                false
            };

            let wildcard_body_stmts: Option<&[&Statement]> =
                if let Expression::Block { statements, .. } = arms[1].body {
                    if statements.is_empty() {
                        None
                    } else {
                        Some(statements)
                    }
                } else {
                    None
                };

            let match_binds_refs_early_check = self.match_expression_binds_refs(value)
                || self.expression_type_contains_reference(value);
            let option_reassigns_early = matches!(
                &arms[0].pattern,
                Pattern::EnumVariant(name, _) if name == "Some" || name.ends_with("::Some")
            ) && self
                .option_arm_reassigns_scrutinee_field(value, arms[0].body);
            let needs_borrow_break_check = (self.match_scrutinee_is_self_method_call(value)
                || self.match_scrutinee_is_self_field(value))
                && (self.match_arms_mutate_self(arms)
                    || option_reassigns_early
                    || (self.inferred_mut_borrowed_params.contains("self")
                        && self.match_arms_call_self_method(arms)));

            if !needs_borrow_break_check
                && (wildcard_body_is_empty || wildcard_body_stmts.is_some())
            {
                let prev_suppress = self.suppress_borrowed_clone;
                // match/if-let scrutinees must not auto-clone indexed fields
                // (`self.entries[i].value.clone()`). Prefer `&place` (prefix below).
                self.suppress_borrowed_clone = true;
                let value_str = if let Expression::MethodCall {
                    object,
                    method,
                    arguments,
                    ..
                } = value
                {
                    if super::rust_stdlib_annotations::is_strip_redundant(method)
                        && arguments.is_empty()
                        && self.expression_produces_str_ref(object)
                    {
                        self.generate_expression(object)
                    } else {
                        self.generate_expression(value)
                    }
                } else {
                    self.generate_expression(value)
                };
                // `Option<&T>` with `T: Copy` (e.g. HashMap::get) → `.copied()` so bindings are owned `T`.
                let use_copied_option = self.match_scrutinee_option_yields_copy(value);
                let value_str = if use_copied_option && !value_str.ends_with(".copied()") {
                    format!("{value_str}.copied()")
                } else {
                    value_str
                };
                // E0507 fix: if let Some(x) / EnumVar(x) = borrowed.field must use & / &mut
                // Skip ref-prefix when `.copied()` already owns the payload.
                let scrutinee_ref_prefix = if use_copied_option {
                    ""
                } else if matches!(
                    &arms[0].pattern,
                    Pattern::EnumVariant(_, binding)
                        if !matches!(binding, crate::parser::EnumPatternBinding::None)
                ) {
                    let is_some = matches!(
                        &arms[0].pattern,
                        Pattern::EnumVariant(name, _) if name == "Some" || name.ends_with("::Some")
                    );
                    if is_some {
                        self.effective_option_scrutinee_ref_prefix(value, Some(&arms[0]))
                    } else {
                        self.option_scrutinee_ref_prefix(value)
                    }
                } else if matches!(
                    value,
                    Expression::FieldAccess { .. } | Expression::Index { .. }
                ) && self.destructuring_match_moves_out_of_place(value, arms)
                {
                    // Destructuring a non-Copy place by value would move out of it (E0507).
                    "&"
                } else {
                    ""
                };
                let value_str = if scrutinee_ref_prefix.is_empty() {
                    // TDD FIX: When scrutinee is a non-Copy Option field on borrowed/mut-borrowed
                    // self, and we stripped the &/&mut prefix (because binding is used as owned),
                    // we need .clone() to avoid moving out of the borrow.
                    // presence-only `Some(_)` / `None` must borrow (`&place`),
                    // never clone the Option payload.
                    if self.match_scrutinee_is_self_field(value) {
                        if let Some(Type::Option(inner)) = self.infer_expression_type(value) {
                            if !self.is_type_copy(&inner) {
                                let root = self.root_identifier_of_field_or_index_chain(value);
                                let is_behind_borrow = root.is_some_and(|r| {
                                    r == "self"
                                        || self.inferred_borrowed_params.contains(r)
                                        || self.inferred_mut_borrowed_params.contains(r)
                                });
                                if is_behind_borrow {
                                    if Self::option_match_arms_are_presence_only(arms) {
                                        format!("&{}", value_str)
                                    } else {
                                        format!("{}.clone()", value_str)
                                    }
                                } else {
                                    value_str
                                }
                            } else {
                                value_str
                            }
                        } else {
                            value_str
                        }
                    } else {
                        value_str
                    }
                } else if scrutinee_ref_prefix == "&mut "
                    && value_str.starts_with('&')
                    && !value_str.starts_with("&mut")
                {
                    format!("&mut {}", &value_str[1..])
                } else {
                    let base = if value_str.ends_with(".clone()") {
                        value_str[..value_str.len() - 8].to_string()
                    } else {
                        value_str
                    };
                    format!("{}{}", scrutinee_ref_prefix, base)
                };
                self.suppress_borrowed_clone = prev_suppress;
                let main_arm = &arms[0];

                let mut bound_vars = std::collections::HashSet::new();
                self.extract_pattern_bindings(&main_arm.pattern, &mut bound_vars);

                for var in &bound_vars {
                    self.match_arm_bindings.insert(var.clone());
                }

                // `.copied()` yields owned Copy payloads — do not treat bindings as `&T`.
                let added_borrowed: Vec<String> = if use_copied_option {
                    Vec::new()
                } else if match_binds_refs_early_check || !scrutinee_ref_prefix.is_empty() {
                    bound_vars.iter().cloned().collect()
                } else {
                    Vec::new()
                };
                for var in &added_borrowed {
                    self.borrowed_iterator_vars.insert(var.clone());
                }

                let bound_vars_for_cleanup = bound_vars.clone();

                self.local_variable_scopes.push(bound_vars);

                let mut match_bound_type_entries: Vec<(String, Type)> = if use_copied_option {
                    self.infer_match_bound_types_from_copied_option(value, &main_arm.pattern)
                } else {
                    self.infer_match_bound_types(value, &main_arm.pattern)
                };
                // The codegen prepends & or &mut to the scrutinee, but
                // `infer_match_bound_types` only sees the AST expression
                // (without the ref prefix).  Wrap the inferred binding types
                // so downstream `let x = binding` can trigger `.clone()`.
                if scrutinee_ref_prefix == "&mut " {
                    for entry in &mut match_bound_type_entries {
                        if !matches!(entry.1, Type::Reference(_) | Type::MutableReference(_)) {
                            entry.1 = Type::MutableReference(Box::new(entry.1.clone()));
                        }
                    }
                } else if scrutinee_ref_prefix == "& " || scrutinee_ref_prefix == "&" {
                    for entry in &mut match_bound_type_entries {
                        if !matches!(entry.1, Type::Reference(_) | Type::MutableReference(_)) {
                            entry.1 = Type::Reference(Box::new(entry.1.clone()));
                        }
                    }
                }
                for (var_name, var_type) in &match_bound_type_entries {
                    self.local_var_types
                        .insert(var_name.clone(), var_type.clone());
                }

                // Upgrade pattern bindings to `mut` / `ref mut` when the body mutates them.
                // `ref mut` when the scrutinee is `&mut` OR an indexed Option place on a
                // mutably borrowed collection (`slots[i]` → IndexMut).
                let scrutinee_is_mut_ref = scrutinee_ref_prefix.contains("mut")
                    || self.option_indexed_scrutinee_needs_mut_opt(Some(main_arm), value);
                let body_stmts: &[&Statement] = if let Expression::Block { statements, .. } = main_arm.body { statements.as_slice() } else { &[] };
                let upgraded_pattern = self.upgrade_pattern_mut_bindings(&main_arm.pattern, body_stmts, scrutinee_is_mut_ref, Some(main_arm.body), Some(value));

                let mut output = self.indent();
                output.push_str("if let ");
                let if_let_scrutinee_ty = self.infer_expression_type(value);
                output.push_str(&self.generate_pattern_with_scrutinee(
                    &upgraded_pattern,
                    if_let_scrutinee_ty.as_ref(),
                ));

                if let Some(guard) = &main_arm.guard {
                    output.push_str(" if ");
                    output.push_str(&self.generate_expression(guard));
                }

                output.push_str(" = ");
                output.push_str(&value_str);
                output.push_str(" {\n");

                let has_else = wildcard_body_stmts.is_some();
                let old_in_func_body = self.in_function_body;
                let old_in_void_block = self.in_void_block;
                self.enter_if_let_body(has_else);

                self.indent_level += 1;
                if let Expression::Block { statements, .. } = main_arm.body {
                    // Check the last statement for simple binding return needing deref
                    if match_binds_refs_early_check {
                        if let Some(last_stmt) = statements.last() {
                            if let crate::parser::Statement::Expression { expr, .. } = last_stmt {
                                if let Expression::Identifier { name, .. } = expr {
                                    if added_borrowed.contains(name) {
                                        let binding_type = match_bound_type_entries
                                            .iter()
                                            .find(|(n, _)| n == name)
                                            .map(|(_, t)| t);
                                        let is_copy =
                                            binding_type.is_some_and(|t| self.is_copy_pointee(t));
                                        // Generate all but last, then the derefed last
                                        let all_but_last = &statements[..statements.len() - 1];
                                        output.push_str(&self.generate_block(all_but_last));
                                        output.push_str(&self.indent());
                                        let expr_str = self.generate_expression(expr);
                                        if is_copy {
                                            output.push_str(&format!("*{}\n", expr_str));
                                        } else {
                                            output.push_str(&format!("{}.clone()\n", expr_str));
                                        }
                                        self.indent_level -= 1;
                                        self.in_void_block = old_in_void_block;

                                        output.push_str(&self.indent());
                                        output.push('}');

                                        if let Some(else_stmts) = wildcard_body_stmts {
                                            output.push_str(" else {\n");
                                            self.indent_level += 1;
                                            output.push_str(&self.generate_block(else_stmts));
                                            self.indent_level -= 1;
                                            output.push_str(&self.indent());
                                            output.push('}');
                                        }
                                        self.in_function_body = old_in_func_body;
                                        for var in &added_borrowed {
                                            self.borrowed_iterator_vars.remove(var);
                                        }
                                        self.local_variable_scopes.pop();
                                        for (var_name, _) in &match_bound_type_entries {
                                            self.local_var_types.remove(var_name);
                                        }
                                        for var in &bound_vars_for_cleanup {
                                            self.match_arm_bindings.remove(var);
                                        }
                                        return output;
                                    }
                                }
                            }
                        }
                    }
                    output.push_str(&self.generate_block(statements));
                } else {
                    // Simple expression body — check for deref
                    let mut body_str = self.generate_expression(main_arm.body);
                    if match_binds_refs_early_check {
                        if let Expression::Identifier { name, .. } = main_arm.body {
                            // Unit enum constructors (`None`) are not ref bindings.
                            if !name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                                && added_borrowed.contains(name)
                            {
                                let binding_type = match_bound_type_entries
                                    .iter()
                                    .find(|(n, _)| n == name)
                                    .map(|(_, t)| t);
                                let is_copy = binding_type.is_some_and(|t| self.is_copy_pointee(t));
                                if is_copy {
                                    body_str = format!("*{}", body_str);
                                } else {
                                    body_str = format!("{}.clone()", body_str);
                                }
                            }
                        } else if let Some(rewritten) = self
                            .rewrite_some_wrapper_for_ref_match_binding(
                                main_arm.body,
                                &match_bound_type_entries,
                                &added_borrowed,
                            )
                        {
                            body_str = rewritten;
                        } else if let Some(rewritten) = self.rewrite_some_ident_arm_string(
                            body_str.trim(),
                            &match_bound_type_entries,
                            &added_borrowed,
                        ) {
                            body_str = rewritten;
                        }
                    }
                    self.cast_usize_arm_to_return_int(&mut body_str, main_arm.body);
                    output.push_str(&self.indent());
                    output.push_str(&body_str);
                    // `else` arm present and the match is the function's value: this arm is the value too
                    output.push_str(if has_else && value_tail { "\n" } else { ";\n" });
                }
                self.indent_level -= 1;
                self.in_void_block = old_in_void_block;

                output.push_str(&self.indent());
                output.push('}');

                if let Some(else_stmts) = wildcard_body_stmts {
                    output.push_str(" else {\n");
                    self.indent_level += 1;
                    output.push_str(&self.generate_block(else_stmts));
                    self.indent_level -= 1;
                    output.push_str(&self.indent());
                    output.push('}');
                }

                self.in_function_body = old_in_func_body;

                output.push('\n');

                self.local_variable_scopes.pop();
                for (var_name, _) in &match_bound_type_entries {
                    self.local_var_types.remove(var_name);
                }
                for var in &added_borrowed {
                    self.borrowed_iterator_vars.remove(var);
                }
                for var in &bound_vars_for_cleanup {
                    self.match_arm_bindings.remove(var);
                }

                return output;
            }
        }

        let has_string_literal = arms
            .iter()
            .any(|arm| pattern_analysis::pattern_has_string_literal(&arm.pattern));

        let is_tuple_match = arms
            .iter()
            .any(|arm| matches!(arm.pattern, Pattern::Tuple(_)));

        let prev_suppress_scrutinee = self.suppress_borrowed_clone;
        // do not auto-clone match scrutinees (`].value.clone()`).
        self.suppress_borrowed_clone = true;
        let value_str = if let Expression::MethodCall {
            object,
            method,
            arguments,
            ..
        } = value
        {
            if super::rust_stdlib_annotations::is_strip_redundant(method)
                && arguments.is_empty()
                && self.expression_produces_str_ref(object)
            {
                self.generate_expression(object)
            } else {
                self.generate_match_scrutinee_expr(value, arms)
            }
        } else if let Expression::Call {
            function,
            arguments,
            ..
        } = value
        {
            if let Expression::FieldAccess { object, field, .. } = &**function {
                if super::rust_stdlib_annotations::is_strip_redundant(field)
                    && arguments.is_empty()
                    && self.expression_produces_str_ref(object)
                {
                    self.generate_expression(object)
                } else {
                    self.generate_expression(value)
                }
            } else {
                self.generate_expression(value)
            }
        } else {
            self.generate_match_scrutinee_expr(value, arms)
        };
        self.suppress_borrowed_clone = prev_suppress_scrutinee;

        let match_scrutinee_ty = self.infer_expression_type(value);

        // `Option<&T>` with `T: Copy` (e.g. HashMap::get) → `.copied()` so arm bindings
        // are owned `T` (`Some(v) => v` matches `None => 0.0` without `*v`).
        let use_copied_option = self.match_scrutinee_option_yields_copy(value);
        let value_str = if use_copied_option && !value_str.ends_with(".copied()") {
            format!("{value_str}.copied()")
        } else {
            value_str
        };

        // E0507 fix: match on Option behind a borrow needs & / &mut scrutinee
        let some_arm = arms.iter().find(|arm| {
            matches!(&arm.pattern, Pattern::EnumVariant(name, _) if name == "Some" || name.ends_with("::Some"))
        });
        let option_reassigns = some_arm
            .as_ref()
            .is_some_and(|arm| self.option_arm_reassigns_scrutinee_field(value, arm.body));
        let match_scrutinee_ref_prefix: &str;
        let value_str = if use_copied_option {
            match_scrutinee_ref_prefix = "";
            value_str
        } else if let Some(arm) = some_arm {
            let p = if option_reassigns {
                ""
            } else {
                self.effective_option_scrutinee_ref_prefix(value, Some(arm))
            };
            match_scrutinee_ref_prefix = p;
            if p.is_empty() {
                value_str
            } else if p == "&mut " && value_str.starts_with('&') && !value_str.starts_with("&mut") {
                format!("&mut {}", &value_str[1..])
            } else {
                let base = if value_str.ends_with(".clone()") {
                    value_str[..value_str.len() - 8].to_string()
                } else {
                    value_str
                };
                format!("{}{}", p, base)
            }
        } else {
            match_scrutinee_ref_prefix = "";
            value_str
        };

        // E0507 fix (generalized): non-Option enum patterns with bindings
        // behind a borrowed parameter also need & prefix.
        let value_str = if some_arm.is_none() {
            let has_non_option_binding = arms.iter().any(|arm| {
                matches!(
                    &arm.pattern,
                    Pattern::EnumVariant(name, binding)
                        if !matches!(binding, crate::parser::EnumPatternBinding::None)
                           && name != "Some" && !name.ends_with("::Some")
                           && name != "None" && !name.ends_with("::None")
                )
            });
            if has_non_option_binding {
                let root = self.root_identifier_of_field_or_index_chain(value);
                if let Some(root_name) = root {
                    let field_path_reused = matches!(
                        value,
                        Expression::FieldAccess { .. } | Expression::Index { .. }
                    ) && super::ast_utilities::extract_field_access_path(
                        value,
                    )
                    .is_some_and(|path| {
                        self.auto_clone_analysis.as_ref().is_some_and(|a| {
                            a.needs_clone(&path, self.current_statement_idx).is_some()
                                || a.needs_clone_anywhere(&path)
                        })
                    });
                    let behind_borrow = self.inferred_borrowed_params.contains(root_name)
                        || self.inferred_mut_borrowed_params.contains(root_name);
                    // prefer `match &place` over `.clone()` for reused /
                    // behind-borrow non-Copy field places.
                    if (behind_borrow || field_path_reused)
                        && value_str.ends_with(".clone()")
                        && matches!(
                            value,
                            Expression::FieldAccess { .. } | Expression::Index { .. }
                        )
                    {
                        let base = &value_str[..value_str.len() - 8];
                        format!("&{base}")
                    } else if value_str.ends_with(".clone()") {
                        value_str
                    } else if self.inferred_mut_borrowed_params.contains(root_name) {
                        format!("&mut {}", value_str)
                    } else if self.inferred_borrowed_params.contains(root_name) {
                        // Check if the underlying value type (not the reference) is Copy.
                        // For `e: &E` the expression type is `&E` (Copy since refs are Copy),
                        // but we need to know if `E` itself is Copy to decide the prefix:
                        //   - Copy inner type: use `*e` (deref to get owned Copy value)
                        //   - Non-Copy inner type: use `e` (let match ergonomics handle it)
                        let inner_type_is_copy = if root_name == "self" {
                            self.current_struct_name
                                .as_ref()
                                .is_some_and(|sn| self.is_type_copy(&Type::Custom(sn.clone())))
                        } else {
                            self.infer_expression_type(value)
                                .map(|t| match &t {
                                    Type::Reference(inner) | Type::MutableReference(inner) => {
                                        self.is_type_copy(inner)
                                    }
                                    _ => self.is_type_copy(&t),
                                })
                                .unwrap_or(false)
                        };
                        if inner_type_is_copy {
                            if self.is_place_of_its_own_type(value) {
                                value_str
                            } else {
                                format!("*{}", value_str)
                            }
                        } else if root_name == "self" {
                            // Indexed / field places behind `&self` still move non-Copy
                            // payloads (E0507). Prefer `match &self.entries[i].value`
                            // over `.clone()`.
                            if matches!(
                                value,
                                Expression::FieldAccess { .. } | Expression::Index { .. }
                            ) {
                                format!("&{value_str}")
                            } else {
                                value_str
                            }
                        } else {
                            // Non-Copy type behind shared ref: need & prefix to prevent
                            // moving out of the borrow. Match ergonomics will auto-ref bindings.
                            format!("&{}", value_str)
                        }
                    } else if field_path_reused {
                        // repeated match on a non-Copy owned field — prefer
                        // `match &place` over move/clone.
                        let base = value_str
                            .strip_suffix(".clone()")
                            .unwrap_or(value_str.as_str());
                        if base.starts_with('&') {
                            base.to_string()
                        } else {
                            format!("&{base}")
                        }
                    } else {
                        value_str
                    }
                } else {
                    value_str
                }
            } else {
                value_str
            }
        } else {
            value_str
        };

        // Destructuring a non-Copy place (`items[0]`, `self.pair`) by value would move out of
        // it (E0507): match the place by reference instead.
        let value_str = if matches!(
            value,
            Expression::FieldAccess { .. } | Expression::Index { .. }
        ) && !value_str.starts_with('&')
            && self.destructuring_match_moves_out_of_place(value, arms)
        {
            let base = value_str
                .strip_suffix(".clone()")
                .unwrap_or(value_str.as_str());
            format!("&{base}")
        } else {
            value_str
        };

        let value_str = self.apply_match_scrutinee_move_clone_if_needed(value_str, value, arms);

        let needs_borrow_break = !self.match_scrutinee_allows_mut_binding_directly(value)
            && (self.match_scrutinee_is_self_method_call(value)
                || self.match_scrutinee_is_self_field(value))
            && (self.match_arms_mutate_self(arms)
                || option_reassigns
                || self.match_arms_call_self_method(arms));
        let use_copied_borrow_break =
            needs_borrow_break && self.match_borrow_break_yields_ref_copy_binding(value);
        let use_cloned_borrow_break = needs_borrow_break
            && !use_copied_borrow_break
            && self.match_borrow_break_yields_cloned_option(value);
        // Copy enum/scalar self-field (`chunks[i].state`) may reassign the
        // place in an arm — still bind by value (Copy); do not force owned-clone.
        let use_owned_copy_field = self.match_borrow_break_yields_owned_copy(value);
        let use_owned_copy_borrow_break = needs_borrow_break
            && !use_copied_borrow_break
            && !use_cloned_borrow_break
            && (use_owned_copy_field
                || (!option_reassigns && self.match_borrow_break_yields_owned_copy_option(value)));
        // Owned-option borrow-break is for method returns (`self.network.poll()` →
        // `Option<T>`). Self-field / index Option must clone into an owned temp so
        // mut / ref-mut arms and scrutinee reassignment do not overlap borrows.
        let use_owned_option_borrow_break = needs_borrow_break
            && !use_copied_borrow_break
            && !use_cloned_borrow_break
            && !use_owned_copy_borrow_break
            && !option_reassigns
            && !self.match_scrutinee_is_self_field(value)
            && self.match_borrow_break_yields_owned_option(value);
        // owned `Result<T, E>` method returns — same as owned Option.
        let use_owned_result_borrow_break = needs_borrow_break
            && !use_copied_borrow_break
            && !use_cloned_borrow_break
            && !use_owned_copy_borrow_break
            && !use_owned_option_borrow_break
            && !option_reassigns
            && !self.match_scrutinee_is_self_field(value)
            && self.match_borrow_break_yields_owned_result(value);
        let use_owned_clone_borrow_break = needs_borrow_break
            && !use_copied_borrow_break
            && !use_cloned_borrow_break
            && !use_owned_copy_borrow_break
            && !use_owned_option_borrow_break
            && !use_owned_result_borrow_break
            && (self.match_borrow_break_yields_owned_clone(value) || option_reassigns);
        let borrow_break_as_ref = needs_borrow_break
            && !use_copied_borrow_break
            && !use_cloned_borrow_break
            && !use_owned_copy_borrow_break
            && !use_owned_option_borrow_break
            && !use_owned_result_borrow_break
            && !use_owned_clone_borrow_break;

        let mut output = self.indent();

        // Owned clone borrow-break always uses `let mut`: arms either mutate
        // bindings, write back the scrutinee, or move non-Copy payloads out of
        // the cloned value (blend-tree / inventory patterns).
        let owned_break_needs_mut = use_owned_clone_borrow_break
            || ((use_owned_copy_borrow_break
                || use_owned_option_borrow_break
                || use_owned_result_borrow_break)
                && self.match_borrow_break_temp_needs_mut(arms, value));
        let borrow_break_let = if owned_break_needs_mut {
            "let mut __match_borrow_break"
        } else {
            "let __match_borrow_break"
        };

        if needs_borrow_break {
            if use_copied_borrow_break {
                // Scrutinee may already have `.copied()` from `use_copied_option`
                // (HashMap::get → Option<&Copy>). Do not append a second `.copied()`.
                let borrowed = if value_str.ends_with(".copied()") {
                    value_str.clone()
                } else {
                    format!("{}.copied()", value_str)
                };
                output.push_str(&format!("let __match_borrow_break = {};\n", borrowed));
                output.push_str(&self.indent());
                output.push_str("match __match_borrow_break");
            } else if use_cloned_borrow_break {
                let borrowed = if value_str.ends_with(".cloned()") {
                    value_str.clone()
                } else {
                    format!("{}.cloned()", value_str)
                };
                output.push_str(&format!("let __match_borrow_break = {};\n", borrowed));
                output.push_str(&self.indent());
                output.push_str("match __match_borrow_break");
            } else if use_owned_copy_borrow_break
                || use_owned_option_borrow_break
                || use_owned_result_borrow_break
            {
                // field emit may have appended `.clone()` before we chose the
                // Copy borrow-break path — strip so we never get `.clone().clone()`.
                let mut owned = if use_owned_copy_borrow_break { self.strip_leading_borrow_prefix(&value_str) } else { value_str.clone() }; // a Copy scrutinee is copied (arms bind payloads by value)
                while owned.ends_with(".clone()") {
                    owned.truncate(owned.len() - ".clone()".len());
                }
                output.push_str(&format!("{} = {};\n", borrow_break_let, owned));
                output.push_str(&self.indent());
                output.push_str("match __match_borrow_break");
            } else if use_owned_clone_borrow_break {
                let expr = self.generate_expression(value);
                let mut raw = self.strip_leading_borrow_prefix(&expr);
                // Field emit may already have `.clone()` — do not stack another
                // (cross-module Copy lag / double-clone).
                while raw.ends_with(".clone()") {
                    raw.truncate(raw.len() - ".clone()".len());
                }
                output.push_str(&format!("{} = {}.clone();\n", borrow_break_let, raw));
                output.push_str(&self.indent());
                output.push_str("match __match_borrow_break");
            } else {
                output.push_str(&format!(
                    "let __match_borrow_break = {}.map(|__v| __v.to_owned());\n",
                    value_str
                ));
                output.push_str(&self.indent());
                output.push_str("match __match_borrow_break.as_ref()");
            }
        } else {
            output.push_str("match ");
            if has_string_literal && !is_tuple_match {
                let scrutinee =
                    crate::codegen::rust::string_utilities::maybe_append_as_str_for_match(
                        &value_str,
                        &self.inferred_borrowed_params,
                        &self.current_function_params,
                        self.infer_expression_type(value).as_ref(),
                    );
                output.push_str(&scrutinee);
            } else {
                output.push_str(&value_str);
            }
        }

        output.push_str(" {\n");

        self.indent_level += 1;

        let match_binds_refs = if use_copied_borrow_break
            || use_cloned_borrow_break
            || use_owned_copy_borrow_break
            || use_owned_option_borrow_break
            || use_owned_clone_borrow_break
            || use_copied_option
        {
            false
        } else {
            self.match_expression_binds_refs(value)
                || value_str.starts_with('&')
                || borrow_break_as_ref
        };

        let needs_string_conversion = string_utilities::match_arms_need_owned_string_coercion(
            arms,
            self.infer_expression_type(value).as_ref(),
            &self.current_function_return_type,
            |body| self.expr_suggests_owned_string_coercion(body),
        );

        let old_in_statement_match = self.in_statement_match;
        let match_is_statement = self.current_function_return_type.is_none();
        if match_is_statement {
            self.in_statement_match = true;
        }

        // If any arm has an empty body (returns ()), treat all arms as void
        // to prevent type mismatches between () and non-() return values.
        let has_void_arm = arms.iter().any(
            |arm| matches!(arm.body, Expression::Block { statements, .. } if statements.is_empty()),
        );

        let scrutinee_type_has_ref = self.expression_type_contains_reference(value);
        // When the scrutinee has been dereferenced (`*self`, `*e`, etc.) for a Copy type,
        // the match operates on an owned value and pattern bindings are owned — NOT refs.
        // Generalized from the original `value_str == "*self"` to handle all Copy params.
        let mut owned_bindings_from_copy_deref =
            if let Some(deref_name) = value_str.strip_prefix('*') {
                if deref_name == "self" {
                    self.current_struct_name
                        .as_ref()
                        .is_some_and(|sn| self.is_type_copy(&Type::Custom(sn.clone())))
                } else if let Some(ty) = self.infer_expression_type(value) {
                    let inner = match &ty {
                        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                        other => other,
                    };
                    self.is_type_copy(inner) && !Self::type_contains_reference(inner)
                } else {
                    false
                }
            } else {
                false
            };
        if use_copied_borrow_break
            || use_cloned_borrow_break
            || use_owned_copy_borrow_break
            || use_owned_clone_borrow_break
            || use_copied_option
        {
            owned_bindings_from_copy_deref = true;
        }
        // `apply_match_scrutinee_move_clone_if_needed` appends `.clone()` when a
        // non-Copy field/path is matched twice (`body.shape` → `body.shape.clone()`). The
        // match then binds owned payloads — never treat them as `&f32` / force `r.clone()`.
        if value_str.ends_with(".clone()") {
            owned_bindings_from_copy_deref = true;
        }

        // When codegen prepends `&` / `&mut` on the scrutinee (`match &node.children`),
        // pattern bindings are reference types even if `match_expression_binds_refs` is false.
        // Same for `match __match_borrow_break.as_ref() { ... }`.
        // Owned borrow-break clones match on owned enum values — never ref-bindings.
        let scrutinee_prefix_binds_refs = if use_copied_borrow_break
            || use_cloned_borrow_break
            || use_owned_copy_borrow_break
            || use_owned_clone_borrow_break
            || use_copied_option
        {
            false
        } else {
            !match_scrutinee_ref_prefix.is_empty() || borrow_break_as_ref
        };

        let sibling_tuple = self.sibling_arm_tuple_slots(value, arms);
        for arm in arms {
            let body_stmts: &[&Statement<'ast>] =
                if let Expression::Block { statements, .. } = arm.body {
                    statements.as_slice()
                } else {
                    &[]
                };
            // Owned clone/copy borrow-break matches owned values — upgrade to `mut`,
            // never `ref mut` (which would require a mutable place behind a reference).
            let scrutinee_is_ref_for_upgrade = if use_owned_clone_borrow_break
                || use_owned_copy_borrow_break
                || use_copied_borrow_break
                || use_cloned_borrow_break
                || use_owned_option_borrow_break
            {
                false
            } else {
                match_scrutinee_ref_prefix.contains("mut")
                    || self.option_indexed_scrutinee_needs_mut_opt(Some(arm), value)
            };
            let upgraded_pattern = self.upgrade_pattern_mut_bindings(
                &arm.pattern,
                body_stmts,
                scrutinee_is_ref_for_upgrade,
                Some(arm.body),
                Some(value),
            );
            output.push_str(&self.indent());
            output.push_str(
                &self.generate_pattern_with_scrutinee(
                    &upgraded_pattern,
                    match_scrutinee_ty.as_ref(),
                ),
            );

            if let Some(guard) = &arm.guard {
                output.push_str(" if ");
                output.push_str(&self.generate_guard_with_bindings(&arm.pattern, guard));
            }

            output.push_str(" => ");

            let mut bound_vars = std::collections::HashSet::new();
            self.extract_pattern_bindings(&arm.pattern, &mut bound_vars);

            let added_borrowed: Vec<String> =
                if (match_binds_refs || scrutinee_type_has_ref || scrutinee_prefix_binds_refs)
                    && !owned_bindings_from_copy_deref
                {
                    let inferred = self.infer_match_bound_types(value, &arm.pattern);
                    let struct_enum_fields = matches!(
                        &arm.pattern,
                        Pattern::EnumVariant(_, EnumPatternBinding::Struct(_, _))
                    );
                    let match_self_ref = matches!(
                        value,
                        Expression::Identifier { name, .. } if name == "self"
                    ) && match_binds_refs;
                    bound_vars
                        .iter()
                        .filter(|var| {
                            let is_copy_payload = inferred.iter().any(|(name, ty)| {
                                name == *var && {
                                    // `&Note` / `&String` are Copy as references, but match
                                    // ergonomics still bind `&T` — do not treat them as owned
                                    // Copy payloads (P3.638 / NoteStore::update).
                                    let inner = match ty {
                                        Type::Reference(inner) | Type::MutableReference(inner) => {
                                            inner.as_ref()
                                        }
                                        other => other,
                                    };
                                    !matches!(ty, Type::Reference(_) | Type::MutableReference(_))
                                        && self.is_type_copy(inner)
                                }
                            });
                            // Copy payloads bind by value on owned scrutinees (BatchHandle); `match self` with `&self` and
                            // a scrutinee emitted `&place` bind `&T` (match ergonomics): kept borrowed, comparisons emit `*`.
                            if is_copy_payload && !match_self_ref && !value_str.starts_with('&') {
                                return false;
                            }
                            if struct_enum_fields {
                                return true;
                            }
                            if scrutinee_prefix_binds_refs {
                                return true;
                            }
                            if match_binds_refs {
                                // Borrowed `match self` on non-Copy enum payloads binds owned
                                // values (call sites add `&` via IR coercion). Only ref-bind when
                                // inference says the payload is already a reference type —
                                // except Copy payloads under `match_self_ref` (above).
                                if match_self_ref
                                    && matches!(
                                        &arm.pattern,
                                        Pattern::EnumVariant(_, EnumPatternBinding::Single(_))
                                    )
                                {
                                    if is_copy_payload {
                                        return true;
                                    }
                                    return inferred.iter().any(|(name, ty)| {
                                        name == *var
                                            && matches!(
                                                ty,
                                                Type::Reference(_) | Type::MutableReference(_)
                                            )
                                    });
                                }
                                return true;
                            }
                            inferred.iter().any(|(name, ty)| {
                                name == *var
                                    && matches!(ty, Type::Reference(_) | Type::MutableReference(_))
                            })
                        })
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
            for var in &added_borrowed {
                self.borrowed_iterator_vars.insert(var.clone());
            }

            // Track owned match bindings only — ref bindings stay in borrowed_iterator_vars.
            for var in &bound_vars {
                if !added_borrowed.contains(var) {
                    self.match_arm_bindings.insert(var.clone());
                }
            }

            let bound_vars_for_cleanup = bound_vars.clone();

            self.local_variable_scopes.push(bound_vars);

            let mut match_bound_type_entries: Vec<(String, Type)> =
                if use_owned_clone_borrow_break || use_owned_copy_borrow_break {
                    self.infer_match_bound_types_owned(value, &arm.pattern)
                } else if use_copied_borrow_break || use_cloned_borrow_break || use_copied_option {
                    // HashMap::get + `.copied()` → owned Copy bindings.
                    self.infer_match_bound_types_from_copied_option(value, &arm.pattern)
                } else {
                    self.infer_match_bound_types(value, &arm.pattern)
                };
            // Wrap binding types with the ref kind matching the
            // generated scrutinee prefix (see if-let equivalent above).
            let skip_ref_wrap_on_bound_types = use_copied_borrow_break
                || use_cloned_borrow_break
                || use_owned_copy_borrow_break
                || use_owned_clone_borrow_break
                || use_copied_option;
            if !skip_ref_wrap_on_bound_types && match_scrutinee_ref_prefix == "&mut " {
                for entry in &mut match_bound_type_entries {
                    if !matches!(entry.1, Type::Reference(_) | Type::MutableReference(_)) {
                        entry.1 = Type::MutableReference(Box::new(entry.1.clone()));
                    }
                }
            } else if !skip_ref_wrap_on_bound_types
                && (match_scrutinee_ref_prefix == "& "
                    || match_scrutinee_ref_prefix == "&"
                    || ((match_binds_refs
                        || scrutinee_type_has_ref
                        || scrutinee_prefix_binds_refs)
                        && !owned_bindings_from_copy_deref))
            {
                for entry in &mut match_bound_type_entries {
                    if !matches!(entry.1, Type::Reference(_) | Type::MutableReference(_)) {
                        // Copy payloads bind by value, unless the emitted scrutinee is `&place` (`x: &f32`).
                        if self.is_type_copy(&entry.1) && !value_str.starts_with('&') {
                            continue;
                        }
                        entry.1 = Type::Reference(Box::new(entry.1.clone()));
                    }
                }
            }
            for (var_name, var_type) in &match_bound_type_entries {
                self.local_var_types
                    .insert(var_name.clone(), var_type.clone());
            }

            let old_in_match_arm = self.in_match_arm_needing_string;
            if needs_string_conversion {
                self.in_match_arm_needing_string = true;
            }

            let old_void_block = self.in_void_block;
            if has_void_arm {
                self.in_void_block = true;
            }
            self.offer_arm_tuple_slots(arm.body, &sibling_tuple);
            let mut arm_str = self.generate_expression(arm.body);
            self.in_void_block = old_void_block;
            self.cast_usize_arm_to_return_int(&mut arm_str, arm.body);
            self.in_match_arm_needing_string = old_in_match_arm;

            // `Some(value.clone())` does not end with `.clone()` — still rewrite
            // so the payload clone is the one that survives later peels (P3.638).
            let arm_already_clones_binding =
                arm_str.ends_with(".clone()") && !arm_str.trim().starts_with("Some(");
            if (match_binds_refs || scrutinee_type_has_ref || scrutinee_prefix_binds_refs)
                && !owned_bindings_from_copy_deref
                && !arm_already_clones_binding
            {
                // Extract the binding name from either a direct identifier
                // or a block whose only/last statement is an expression identifier
                let binding_name: Option<&str> =
                    if let Expression::Identifier { name, .. } = arm.body {
                        Some(name)
                    } else if let Expression::Block { statements, .. } = arm.body {
                        if let Some(Statement::Expression { expr, .. }) = statements.last() {
                            if let Expression::Identifier { name, .. } = expr {
                                Some(name)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                let is_simple_binding_return = binding_name.is_some_and(|n| {
                    // Unit enum constructors (`None`) are not ref bindings.
                    !n.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        && added_borrowed.contains(&n.to_string())
                });
                if is_simple_binding_return {
                    let bname = binding_name.unwrap();
                    let binding_type = match_bound_type_entries
                        .iter()
                        .find(|(n, _)| n == bname)
                        .map(|(_, t)| t);
                    let inner_type = match binding_type {
                        Some(Type::Reference(inner)) | Some(Type::MutableReference(inner)) => {
                            Some(inner.as_ref())
                        }
                        other => other,
                    };
                    let is_copy = inner_type.is_some_and(|t| {
                        self.is_type_copy(t)
                            && !crate::codegen::rust::string_utilities::type_is_owned_string(t)
                            && !matches!(t, Type::Custom(_))
                    });
                    // For block bodies, replace the binding name inside the
                    // generated string since we can't prefix the whole block.
                    let deref_expr = if is_copy {
                        format!("*{}", bname)
                    } else {
                        format!("{}.clone()", bname)
                    };
                    if let Expression::Identifier { .. } = arm.body {
                        arm_str = deref_expr;
                    } else {
                        // Block body: replace the last occurrence of the
                        // bare binding with its dereffed version
                        if let Some(pos) = arm_str.rfind(bname) {
                            let after = pos + bname.len();
                            if after >= arm_str.len()
                                || !arm_str[after..after + 1]
                                    .chars()
                                    .next()
                                    .unwrap_or(' ')
                                    .is_alphanumeric()
                            {
                                arm_str.replace_range(pos..after, &deref_expr);
                            }
                        }
                    }
                } else if let Some(rewritten) = self.rewrite_some_wrapper_for_ref_match_binding(
                    arm.body,
                    &match_bound_type_entries,
                    &added_borrowed,
                ) {
                    arm_str = rewritten;
                } else if let Some(rewritten) = self.rewrite_some_ident_arm_string(
                    arm_str.trim(),
                    &match_bound_type_entries,
                    &added_borrowed,
                ) {
                    arm_str = rewritten;
                }
            }

            self.local_variable_scopes.pop();

            for (var_name, _) in &match_bound_type_entries {
                self.local_var_types.remove(var_name);
            }

            for var in &added_borrowed {
                self.borrowed_iterator_vars.remove(var);
            }

            // TDD FIX: Clean up match arm bindings after each arm
            for var in &bound_vars_for_cleanup {
                self.match_arm_bindings.remove(var);
            }
            let is_string_literal = matches!(
                &arm.body,
                Expression::Literal {
                    value: Literal::String(_),
                    ..
                }
            );

            if needs_string_conversion
                && is_string_literal
                && !string_utilities::already_owned_string_expr(&arm_str)
            {
                arm_str = string_utilities::coerce_expr_to_owned_string(&arm_str);
            }

            // P3.513: call-site `&mut note` is the source of truth. Nested
            // `route_match` graphs often fail `infer_match_bound_types`, so
            // upgrade_pattern_mut_bindings leaves `Some(note)` immutable.
            Self::sync_output_some_mut_from_body(
                &mut output,
                &arm_str,
                bound_vars_for_cleanup.iter(),
            );

            output.push_str(&arm_str);
            output.push_str(",\n");
        }

        self.in_statement_match = old_in_statement_match;
        self.close_match(&mut output, value, arms);
        output
    }

    /// Close a `match`. A scalar scrutinee (integer, string) whose arms are all literals or ranges, with no
    /// wildcard, gets a panicking fallback arm: the spec says a value no arm covers panics at run time, and
    /// rustc cannot see that ranges plus a missing wildcard are the program's own gap.
    fn close_match(&mut self, output: &mut String, value: &Expression<'ast>, arms: &[MatchArm<'ast>]) {
        fn literal_or_range(p: &Pattern<'_>) -> bool {
            match p {
                Pattern::Literal(_) | Pattern::Range { .. } => true,
                Pattern::Or(ps) => ps.iter().all(literal_or_range),
                _ => false,
            }
        }
        let literal_only = !arms.is_empty() && arms.iter().all(|a| a.guard.is_none() && literal_or_range(&a.pattern));
        let scalar = literal_only
            && self.infer_expression_type(value).is_some_and(|t| {
                Self::int_type_from_assignment_target(&t).is_some() || crate::codegen::rust::types::is_windjammer_text_type(&t)
            });
        if scalar {
            output.push_str(&format!("{}_ => panic!(\"non-exhaustive match\"),\n", self.indent()));
        }
        self.indent_level -= 1;
        output.push_str(&self.indent());
        output.push_str("}\n");
    }

    /// When the generated arm body borrows `&mut binding`, the pattern must bind `mut`.
    /// Nested `route_match` / `generate_block_expr` matches often skip type-inferred upgrade.
    pub(in crate::codegen::rust) fn apply_mut_bind_when_body_emits_mut_borrow(
        pattern: &str,
        body: &str,
        bound_vars: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> String {
        let mut out = pattern.to_string();
        for var in bound_vars {
            let var = var.as_ref();
            if !body.contains(&format!("&mut {var}")) {
                continue;
            }
            let imm = format!("Some({var})");
            let mutp = format!("Some(mut {var})");
            if out.contains(&imm) && !out.contains(&mutp) {
                out = out.replace(&imm, &mutp);
            }
        }
        out
    }

    fn sync_output_some_mut_from_body<'a>(
        output: &mut String,
        body: &str,
        bound_vars: impl IntoIterator<Item = &'a String>,
    ) {
        for var in bound_vars {
            if !body.contains(&format!("&mut {var}")) {
                continue;
            }
            let imm = format!("Some({var})");
            let mutp = format!("Some(mut {var})");
            if let Some(pos) = output.rfind(&imm) {
                if !output[pos..].starts_with(&mutp) {
                    output.replace_range(pos..pos + imm.len(), &mutp);
                }
            }
        }
    }

    /// `Some(x)` / `Ok(x)` (or a block containing only that expression) where `x` is a
    /// match binding under ref ergonomics; used to upgrade to owned `Option`/`Result`.
    fn match_arm_wrapper_call_single_ident<'e>(
        body: &'e Expression<'e>,
    ) -> Option<(&'e str, &'e str)> {
        let expr = match body {
            Expression::Block { statements, .. } => {
                if statements.len() != 1 {
                    return None;
                }
                match statements[0] {
                    Statement::Expression { expr, .. } => expr,
                    _ => return None,
                }
            }
            other => other,
        };
        let Expression::Call {
            function,
            arguments,
            ..
        } = expr
        else {
            return None;
        };
        if arguments.len() != 1 {
            return None;
        }
        let Expression::Identifier { name: fname, .. } = &**function else {
            return None;
        };
        let wrapper = if fname == "Some" || fname.ends_with("::Some") {
            "Some"
        } else if fname == "Ok" || fname.ends_with("::Ok") {
            "Ok"
        } else {
            return None;
        };
        let (_, arg) = &arguments[0];
        let Expression::Identifier { name: inner, .. } = &**arg else {
            return None;
        };
        Some((wrapper, inner.as_str()))
    }

    fn match_arm_some_call_single_ident<'e>(body: &'e Expression<'e>) -> Option<&'e str> {
        let (wrapper, inner) = Self::match_arm_wrapper_call_single_ident(body)?;
        (wrapper == "Some").then_some(inner)
    }

    /// When match ergonomics bind `x` as `&T` but the arm returns `Some(x)` expecting
    /// `Option<T>`, emit `Some(*x)` for `Copy` `&T`, bare `Some(x)` for owned Copy, else clone.
    pub(in crate::codegen::rust) fn rewrite_some_wrapper_for_ref_match_binding(
        &self,
        arm_body: &'ast Expression<'ast>,
        match_bound_type_entries: &[(String, Type)],
        added_borrowed: &[String],
    ) -> Option<String> {
        let (wrapper, inner) = Self::match_arm_wrapper_call_single_ident(arm_body)?;
        if !added_borrowed.iter().any(|n| n == inner) {
            return None;
        }
        let binding_type = match_bound_type_entries
            .iter()
            .find(|(n, _)| n == inner)
            .map(|(_, t)| t);
        let inner_expr = Self::some_wrapper_payload_rust(self, inner, binding_type)?;
        Some(format!("{wrapper}({inner_expr})"))
    }

    /// Fallback when `infer_match_bound_types` is empty / AST shape misses: `Some(x)` lowering
    /// is always plain text; salvage from generated Rust substring.
    pub(in crate::codegen::rust) fn rewrite_some_ident_arm_string(
        &self,
        arm_str: &str,
        match_bound_type_entries: &[(String, Type)],
        added_borrowed: &[String],
    ) -> Option<String> {
        let s = arm_str.trim();
        let (wrapper, rest) = if let Some(rest) = s.strip_prefix("Some(") {
            ("Some", rest)
        } else {
            let rest = s.strip_prefix("Ok(")?;
            ("Ok", rest)
        };
        if !rest.ends_with(')') {
            return None;
        }
        let inner = rest[..rest.len().saturating_sub(1)].trim();
        // Allow rewriting `Some(value.clone())` once binding types are known.
        let bare = inner.strip_suffix(".clone()").unwrap_or(inner).trim();
        if !Self::looks_like_simple_binding_ident(bare) || !added_borrowed.iter().any(|n| n == bare)
        {
            return None;
        }
        let binding_type = match_bound_type_entries
            .iter()
            .find(|(n, _)| n == bare)
            .map(|(_, t)| t);
        let inner_expr = Self::some_wrapper_payload_rust(self, bare, binding_type)?;
        Some(format!("{wrapper}({inner_expr})"))
    }

    fn some_wrapper_payload_rust(
        &self,
        binding: &str,
        binding_type: Option<&Type>,
    ) -> Option<String> {
        let mut ty = binding_type?;
        while let Type::Reference(inner) | Type::MutableReference(inner) = ty {
            ty = inner.as_ref();
        }
        // `&String` / `&Note` (and double-wrapped refs from match ergonomics) are Copy
        // as references. Owned `String` / struct returns still need `.clone()` (P3.638).
        if crate::codegen::rust::string_utilities::type_is_owned_string(ty)
            || (matches!(ty, Type::Custom(_)) && !self.is_type_copy(ty))
        {
            return Some(format!("{binding}.clone()"));
        }
        if self.is_type_copy(ty) {
            if matches!(
                binding_type,
                Some(Type::Reference(_) | Type::MutableReference(_))
            ) {
                return Some(format!("*{binding}"));
            }
            return Some(binding.to_string());
        }
        Some(format!("{binding}.clone()"))
    }

    fn looks_like_simple_binding_ident(inner: &str) -> bool {
        let mut ch = inner.chars();
        let Some(c0) = ch.next() else {
            return false;
        };
        if !(c0.is_ascii_alphabetic() || c0 == '_') {
            return false;
        }
        ch.all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    /// Boolean `matches!(scrutinee, Some(_))` path: presence-only Option on a
    // borrowed place must not clone (usd `has_mesh`).
    fn generate_boolean_matches_scrutinee(
        &mut self,
        value: &'ast Expression<'ast>,
        arms: &[MatchArm<'ast>],
    ) -> String {
        let presence = Self::option_match_arms_are_presence_only(arms)
            || Self::boolean_matches_arm0_is_option_presence(&arms[0].pattern);
        let prev = self.suppress_borrowed_clone;
        // Always suppress for boolean `matches!` — discriminant checks never need
        // an owned clone of the scrutinee.
        self.suppress_borrowed_clone = true;
        let mut value_str = self.generate_expression(value);
        self.suppress_borrowed_clone = prev;
        while value_str.ends_with(".clone()") {
            value_str.truncate(value_str.len() - ".clone()".len());
        }
        if presence && !value_str.starts_with('&') {
            // Prefer `&place` when Option lives behind `&self` / borrowed root.
            let behind_self = matches!(
                value,
                Expression::FieldAccess { object, .. }
                    if matches!(&**object, Expression::Identifier { name, .. } if name == "self")
            );
            let root = self.root_identifier_of_field_or_index_chain(value);
            let behind = behind_self
                || root.is_some_and(|r| {
                    self.inferred_borrowed_params.contains(r)
                        || self.inferred_mut_borrowed_params.contains(r)
                })
                || !self.option_scrutinee_ref_prefix(value).is_empty();
            if behind {
                return format!("&{}", value_str);
            }
        }
        value_str
    }

    fn boolean_matches_arm0_is_option_presence(pattern: &Pattern<'ast>) -> bool {
        matches!(
            pattern,
            Pattern::EnumVariant(name, binding)
                if (name == "Some" || name.ends_with("::Some"))
                    && matches!(
                        binding,
                        crate::parser::EnumPatternBinding::Wildcard
                            | crate::parser::EnumPatternBinding::None
                    )
        )
    }

    // `Some(_)` / `None` / `_` only — no payload bindings (presence checks).
    fn option_match_arms_are_presence_only(arms: &[MatchArm<'ast>]) -> bool {
        if arms.is_empty() {
            return false;
        }
        let mut saw_some_wildcard = false;
        for arm in arms {
            match &arm.pattern {
                Pattern::EnumVariant(name, binding)
                    if name == "Some" || name.ends_with("::Some") =>
                {
                    match binding {
                        crate::parser::EnumPatternBinding::Wildcard
                        | crate::parser::EnumPatternBinding::None => {
                            saw_some_wildcard = true;
                        }
                        _ => return false,
                    }
                }
                Pattern::EnumVariant(name, binding)
                    if name == "None" || name.ends_with("::None") =>
                {
                    if !matches!(
                        binding,
                        crate::parser::EnumPatternBinding::None
                            | crate::parser::EnumPatternBinding::Wildcard
                    ) {
                        return false;
                    }
                }
                Pattern::Wildcard => {}
                _ => return false,
            }
        }
        saw_some_wildcard
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// Generation state for the body of an `if let`. Without an `else` the body is a unit statement. With one, a
    /// statement that is not the function's last is not the function's value, so its `else` block keeps its `return`
    /// (a tail `reply(..)` there is rustc E0308), as for `if`/`else`.
    fn enter_if_let_body(&mut self, has_else: bool) {
        if !has_else || !self.current_is_last_statement {
            self.in_function_body = false;
        }
        if !has_else {
            self.in_void_block = true;
        }
    }
}
