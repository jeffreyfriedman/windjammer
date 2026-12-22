//! Discarding let bindings, identifier mentions and parameters moved into owned payloads.

use crate::analyzer::*;
use crate::codegen::rust::type_analysis;
use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// True when `param_name` appears in a field-access expression in `body`.
    pub(super) fn expression_mentions_field_access_of(
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter()
            .any(|stmt| Self::statement_mentions_field_access_of(stmt, param_name))
    }


    fn statement_mentions_field_access_of(stmt: &Statement<'ast>, param_name: &str) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            }
            | Statement::Let { value: expr, .. }
            | Statement::Const { value: expr, .. } => {
                Self::expr_mentions_field_access_of(expr, param_name)
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                Self::expr_mentions_field_access_of(condition, param_name)
                    || Self::expression_mentions_field_access_of(then_block.as_slice(), param_name)
                    || else_block.as_ref().is_some_and(|b| {
                        Self::expression_mentions_field_access_of(b.as_slice(), param_name)
                    })
            }
            Statement::While {
                condition, body, ..
            } => {
                Self::expr_mentions_field_access_of(condition, param_name)
                    || Self::expression_mentions_field_access_of(body.as_slice(), param_name)
            }
            Statement::For { iterable, body, .. } => {
                Self::expr_mentions_field_access_of(iterable, param_name)
                    || Self::expression_mentions_field_access_of(body.as_slice(), param_name)
            }
            Statement::Loop { body, .. } => {
                Self::expression_mentions_field_access_of(body.as_slice(), param_name)
            }
            Statement::Match { value, arms, .. } => {
                Self::expr_mentions_field_access_of(value, param_name)
                    || arms
                        .iter()
                        .any(|arm| Self::expr_mentions_field_access_of(arm.body, param_name))
            }
            _ => false,
        }
    }


    fn expr_mentions_field_access_of(expr: &Expression<'ast>, param_name: &str) -> bool {
        match expr {
            Expression::FieldAccess { object, .. } => {
                matches!(&**object, Expression::Identifier { name, .. } if name == param_name)
                    || Self::expr_mentions_field_access_of(object, param_name)
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                Self::expr_mentions_field_access_of(object, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| Self::expr_mentions_field_access_of(a, param_name))
            }
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                Self::expr_mentions_field_access_of(function, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| Self::expr_mentions_field_access_of(a, param_name))
            }
            Expression::Binary { left, right, .. } => {
                Self::expr_mentions_field_access_of(left, param_name)
                    || Self::expr_mentions_field_access_of(right, param_name)
            }
            Expression::Unary { operand, .. }
            | Expression::TryOp { expr: operand, .. }
            | Expression::Await { expr: operand, .. } => {
                Self::expr_mentions_field_access_of(operand, param_name)
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements
                .iter()
                .any(|e| Self::expr_mentions_field_access_of(e, param_name)),
            Expression::Block { statements, .. } => {
                Self::expression_mentions_field_access_of(statements.as_slice(), param_name)
            }
            _ => false,
        }
    }


    pub(super) fn ast_sibling_method_arg_is_owned_non_copy_formal(
        &self,
        method: &str,
        arg_index: usize,
    ) -> bool {
        let Some(struct_name) = self.current_struct_name.as_ref() else {
            return false;
        };
        if self
            .struct_method_ast_param_field_written
            .get(struct_name)
            .and_then(|methods| methods.get(method))
            .and_then(|flags| flags.get(arg_index))
            .copied()
            == Some(true)
        {
            return false;
        }
        self.struct_method_ast_formal_param_types
            .get(struct_name)
            .and_then(|methods| methods.get(method))
            .and_then(|params| params.get(arg_index))
            .is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && !type_analysis::is_copy_type(t)
            })
    }


    /// True when every use of `param_name` is inside `let _ = (...)` discard bindings.
    /// True when the parameter only appears inside a **tuple** discard binding
    /// like `let _ = (key.bytes.len(), value)` — i.e., a multi-param "suppress
    /// unused" pattern. Keeps source-declared ownership.
    ///
    /// Returns false for simple value discards like `let _ = bytes.len()` —
    /// those represent genuine read-only uses inferred as borrows.
    ///
    /// Also returns false for text types (`string`/`String`/`str`) — borrowing
    /// to `&str` is always correct and more efficient for discarded string params.
    pub(in crate::codegen::rust) fn param_only_used_in_discarding_let_binding(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if body.is_empty() {
            return false;
        }
        if let Some(param) = func.parameters.iter().find(|p| p.name == param_name) {
            if crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
                return false;
            }
        }
        let mut found_in_tuple_discard = false;
        for stmt in body {
            match stmt {
                Statement::Let { pattern, value, .. } => {
                    if Self::expression_mentions_identifier(value, param_name) {
                        if Self::is_discarding_let_pattern(pattern)
                            && matches!(value, Expression::Tuple { .. })
                        {
                            found_in_tuple_discard = true;
                        } else {
                            return false;
                        }
                    }
                }
                _ => {
                    if Self::statement_mentions_identifier(stmt, param_name) {
                        return false;
                    }
                }
            }
        }
        found_in_tuple_discard
    }


    /// Like [`Self::param_only_used_in_discarding_let_binding`], but every mention must
    /// be a bare identifier in the discard tuple (`let _ = (subject, object)`), not a
    /// field projection (`let _ = (key.bytes.len(), value)`). Bare discards demote to
    /// shared `&T` at call sites (authz-reuse regression); field-projection discards keep owned
    /// engine Key contracts (dogfood MemoryEngine::put).
    pub(in crate::codegen::rust) fn param_only_used_as_bare_id_in_discarding_tuple(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_only_used_in_discarding_let_binding(body, param_name, func) {
            return false;
        }
        for stmt in body {
            if let Statement::Let { pattern, value, .. } = stmt {
                if Self::is_discarding_let_pattern(pattern) {
                    if let Expression::Tuple { elements, .. } = value {
                        for elem in elements {
                            if Self::expression_mentions_identifier(elem, param_name)
                                && !matches!(
                                    elem,
                                    Expression::Identifier { name, .. } if name == param_name
                                )
                            {
                                return false;
                            }
                        }
                    }
                }
            }
        }
        true
    }


    /// True when every mention of `param_name` is inside any discarding `let _ = …`
    /// (tuple or simple). Used to demote discarded WJ `string` formals to `&str`.
    pub(in crate::codegen::rust) fn param_only_used_in_simple_or_tuple_discard(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        if body.is_empty() {
            return false;
        }
        let mut found = false;
        for stmt in body {
            match stmt {
                Statement::Let { pattern, value, .. } => {
                    if Self::expression_mentions_identifier(value, param_name) {
                        if Self::is_discarding_let_pattern(pattern) {
                            found = true;
                        } else {
                            return false;
                        }
                    }
                }
                _ => {
                    if Self::statement_mentions_identifier(stmt, param_name) {
                        return false;
                    }
                }
            }
        }
        found
    }


    pub(in crate::codegen::rust) fn is_discarding_let_pattern(pattern: &Pattern) -> bool {
        match pattern {
            Pattern::Wildcard => true,
            Pattern::Identifier(name) if name == "_" => true,
            Pattern::Tuple(items) => items.iter().all(Self::is_discarding_let_pattern),
            _ => false,
        }
    }


    pub(in crate::codegen::rust) fn statement_mentions_identifier(
        stmt: &Statement,
        name: &str,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => Self::expression_mentions_identifier(expr, name),
            Statement::Return { .. } => false,
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                Self::expression_mentions_identifier(condition, name)
                    || then_block
                        .iter()
                        .any(|s| Self::statement_mentions_identifier(s, name))
                    || else_block.as_ref().is_some_and(|b| {
                        b.iter()
                            .any(|s| Self::statement_mentions_identifier(s, name))
                    })
            }
            Statement::While {
                condition, body, ..
            } => {
                Self::expression_mentions_identifier(condition, name)
                    || body
                        .iter()
                        .any(|s| Self::statement_mentions_identifier(s, name))
            }
            Statement::For { iterable, body, .. } => {
                Self::expression_mentions_identifier(iterable, name)
                    || body
                        .iter()
                        .any(|s| Self::statement_mentions_identifier(s, name))
            }
            Statement::Let {
                value, else_block, ..
            } => {
                Self::expression_mentions_identifier(value, name)
                    || else_block.as_ref().is_some_and(|b| {
                        b.iter()
                            .any(|s| Self::statement_mentions_identifier(s, name))
                    })
            }
            Statement::Assignment { value, .. } => {
                Self::expression_mentions_identifier(value, name)
            }
            Statement::Match { value, arms, .. } => {
                Self::expression_mentions_identifier(value, name)
                    || arms
                        .iter()
                        .any(|arm| Self::expression_mentions_identifier(arm.body, name))
            }
            Statement::Loop { body, .. } => body
                .iter()
                .any(|s| Self::statement_mentions_identifier(s, name)),
            Statement::Defer { statement, .. } => {
                Self::statement_mentions_identifier(statement, name)
            }
            _ => false,
        }
    }


    pub(in crate::codegen::rust) fn expression_mentions_identifier(
        expr: &Expression,
        name: &str,
    ) -> bool {
        match expr {
            Expression::Identifier { name: id, .. } => id == name,
            Expression::MethodCall {
                object, arguments, ..
            } => {
                Self::expression_mentions_identifier(object, name)
                    || arguments
                        .iter()
                        .any(|(_, arg)| Self::expression_mentions_identifier(arg, name))
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                Self::expression_mentions_identifier(function, name)
                    || arguments
                        .iter()
                        .any(|(_, arg)| Self::expression_mentions_identifier(arg, name))
            }
            Expression::Binary { left, right, .. } => {
                Self::expression_mentions_identifier(left, name)
                    || Self::expression_mentions_identifier(right, name)
            }
            Expression::Unary { operand, .. } => {
                Self::expression_mentions_identifier(operand, name)
            }
            Expression::FieldAccess { object, .. } => {
                Self::expression_mentions_identifier(object, name)
            }
            Expression::Index { object, index, .. } => {
                Self::expression_mentions_identifier(object, name)
                    || Self::expression_mentions_identifier(index, name)
            }
            Expression::Block { statements, .. } => statements
                .iter()
                .any(|s| Self::statement_mentions_identifier(s, name)),
            Expression::Tuple { elements, .. } => elements
                .iter()
                .any(|elem| Self::expression_mentions_identifier(elem, name)),
            Expression::StructLiteral { fields, .. } => fields
                .iter()
                .any(|(_, value)| Self::expression_mentions_identifier(value, name)),
            _ => false,
        }
    }


    /// True when `param_name` is moved into a returned/expressed struct or enum payload.
    ///
    /// Covers bare `{ field: param }` and nested constructors such as
    /// `Objective { kind: ObjectiveType::KillEnemies(enemy_type, count) }` so codegen
    /// does not demote stored text params to borrowed formals (`&String` + `.clone()`).
    ///
    /// A bare identifier return (`fn identity(data) { data }`) is **not** a payload
    /// store — that stays owned via `returned_parameters`, not this helper.
    /// True when `param_name` is moved into a struct field, enum variant, constructor,
    /// or other owned payload anywhere in the function body.
    pub(in crate::codegen::rust) fn param_stored_in_owned_payload(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        body.iter()
            .any(|stmt| self.statement_moves_param_into_owned_payload(stmt, param_name))
    }


    /// Associated/`Self::` helpers that only return a WJ `string` param may emit `&str`
    /// + `.to_string()` so constructors can reuse the binding without clone.
    ///   Free-function identity returns stay owned (`extract_path(p)` move, not `&p`).
    pub(in crate::codegen::rust) fn associated_text_identity_return_may_borrow(
        &self,
        func: &FunctionDecl<'ast>,
        param: &Parameter,
        analyzed: &AnalyzedFunction<'_>,
    ) -> bool {
        if self.current_struct_name.is_none() && analyzed.decl.parent_type.is_none() {
            return false;
        }
        if func.parameters.iter().any(|p| p.name == "self") {
            return false;
        }
        if !crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
            return false;
        }
        if matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_)) {
            return false;
        }
        if !analyzed.returned_parameters.contains(&param.name) {
            return false;
        }
        if self.param_stored_in_owned_payload(func.body.as_slice(), &param.name) {
            return false;
        }
        crate::codegen::rust::string_utilities::return_type_expects_owned_string(&func.return_type)
    }


    fn statement_moves_param_into_owned_payload(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
    ) -> bool {
        match stmt {
            Statement::Let {
                pattern,
                value,
                else_block,
                ..
            } => {
                // `let _ = path` / `let _ = (path, n)` discards — not an owned payload store.
                // Treating discard as payload forced WJ `string` formals to stay `String`
                // (regression-049 `replay_all(path)` must emit `&str`).
                let value_is_payload = !Self::is_discarding_let_pattern(pattern)
                    && self.expression_moves_param_into_owned_payload(value, param_name);
                value_is_payload
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_stored_in_owned_payload(b.as_slice(), param_name)
                    })
            }
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => {
                // Bare identity return (`fn id(s: string) -> string { s }`) is not a payload
                // store — ownership is tracked via `returned_parameters`. Nested constructors
                // still count (StructLiteral / Call / MethodCall below).
                if matches!(
                    expr,
                    Expression::Identifier { name, .. } if name == param_name
                ) {
                    false
                } else {
                    self.expression_moves_param_into_owned_payload(expr, param_name)
                }
            }
            Statement::Assignment { value, .. } => {
                // Bare `self.field = param` / `local = param`:
                // - Text (`string`): coerce at assign (`query.to_string()` — P3.346/548).
                //   Do not treat as payload alone so `&str` demotion can still apply when
                //   the binding is also borrowed (`.contains(query)`).
                // - Non-text (`Vec`, custom): bare assign must force Owned — demoting to
                //   `&Vec` leaves `node.items = items` as E0308 (with_items / P3.557).
                // Nested constructors in the RHS still count via
                // `expression_moves_param_into_owned_payload`.
                if matches!(
                    value,
                    Expression::Identifier { name, .. } if name == param_name
                ) {
                    let is_text = self.current_function_params.iter().any(|p| {
                        p.name == param_name
                            && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    });
                    !is_text
                } else {
                    self.expression_moves_param_into_owned_payload(value, param_name)
                }
            }
            Statement::If {
                then_block,
                else_block,
                ..
            } => {
                self.param_stored_in_owned_payload(then_block.as_slice(), param_name)
                    || else_block.as_ref().is_some_and(|b| {
                        self.param_stored_in_owned_payload(b.as_slice(), param_name)
                    })
            }
            Statement::While { body, .. }
            | Statement::Loop { body, .. }
            | Statement::For { body, .. } => {
                self.param_stored_in_owned_payload(body.as_slice(), param_name)
            }
            Statement::Match { value, arms, .. } => {
                // Scrutinee may construct consuming enum payloads:
                // `match Value::Text(label) { ... }` (embedded-crate `owned_string`).
                // Bare `match name { "lit" => ... }` only borrows for pattern matching —
                // do not treat a top-level identifier scrutinee as a payload store.
                let scrutinee_stores = match value {
                    Expression::Call { .. }
                    | Expression::MethodCall { .. }
                    | Expression::StructLiteral { .. }
                    | Expression::Tuple { .. }
                    | Expression::Array { .. } => {
                        self.expression_moves_param_into_owned_payload(value, param_name)
                    }
                    _ => false,
                };
                scrutinee_stores
                    || arms.iter().any(|arm| {
                        self.expression_moves_param_into_owned_payload(arm.body, param_name)
                    })
            }
            Statement::Defer { statement, .. } => {
                self.statement_moves_param_into_owned_payload(statement, param_name)
            }
            _ => false,
        }
    }


    /// Single-expression bodies that move a param into struct/enum/constructor payload.
    /// Prefer [`Self::param_stored_in_owned_payload`] for multi-statement functions.
    pub(in crate::codegen::rust) fn param_moves_via_struct_literal_init(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        self.param_stored_in_owned_payload(body, param_name)
    }


    fn call_argument_stores_owned_payload_in_registry(
        &self,
        function: &Expression<'ast>,
        arg_index: usize,
        arg_count: usize,
        registry: &crate::analyzer::SignatureRegistry,
    ) -> bool {
        crate::analyzer::Analyzer::call_argument_stores_owned_payload(
            function, arg_index, arg_count, registry,
        )
    }


    fn method_call_argument_stores_owned_payload_in_registry(
        &self,
        method: &str,
        receiver_type: Option<&str>,
        arg_index: usize,
        arg_count: usize,
        registry: &crate::analyzer::SignatureRegistry,
    ) -> bool {
        crate::analyzer::Analyzer::method_call_argument_stores_owned_payload(
            method,
            receiver_type,
            arg_index,
            arg_count,
            registry,
        )
    }


    fn call_argument_stores_owned_payload(
        &self,
        function: &Expression<'ast>,
        arg_index: usize,
        arg_count: usize,
    ) -> bool {
        if self.call_argument_stores_owned_payload_in_registry(
            function,
            arg_index,
            arg_count,
            &self.signature_registry,
        ) {
            return true;
        }
        self.global_signature_registry().is_some_and(|global| {
            self.call_argument_stores_owned_payload_in_registry(
                function, arg_index, arg_count, global,
            )
        })
    }


    fn method_call_argument_stores_owned_payload(
        &self,
        method: &str,
        object: &Expression<'ast>,
        arg_index: usize,
        arg_count: usize,
    ) -> bool {
        let receiver_type = self
            .mc_infer_method_receiver_type_name(object)
            .or_else(|| Self::receiver_type_name_for_payload_storage(object));
        if self.method_call_argument_stores_owned_payload_in_registry(
            method,
            receiver_type.as_deref(),
            arg_index,
            arg_count,
            &self.signature_registry,
        ) {
            return true;
        }
        self.global_signature_registry().is_some_and(|global| {
            self.method_call_argument_stores_owned_payload_in_registry(
                method,
                receiver_type.as_deref(),
                arg_index,
                arg_count,
                global,
            )
        })
    }


    fn receiver_type_name_for_payload_storage(object: &Expression<'ast>) -> Option<String> {
        match object {
            Expression::Identifier { name, .. }
                if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) =>
            {
                Some(name.clone())
            }
            Expression::FieldAccess { object, .. } => {
                Self::receiver_type_name_for_payload_storage(object)
            }
            _ => None,
        }
    }


    /// `Some`/`Ok`/`Err` / `Type::Variant` (PascalCase after `::` or FieldAccess).
    /// Static methods (`Type::snake_case`) are excluded — they are not payload stores.
    fn call_is_enum_or_lang_payload_constructor(function: &Expression<'ast>) -> bool {
        crate::analyzer::Analyzer::is_language_level_call_payload_store(function)
    }


    /// Recurse into nested constructors without treating a bare identifier arg as a store.
    fn expression_moves_param_into_nested_owned_payload(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::Call { .. }
            | Expression::StructLiteral { .. }
            | Expression::MethodCall { .. }
            | Expression::Tuple { .. }
            | Expression::Array { .. }
            | Expression::Block { .. } => {
                self.expression_moves_param_into_owned_payload(expr, param_name)
            }
            _ => false,
        }
    }


    /// Identifier moved into a struct field, tuple/array element, or enum/Option/constructor.
    fn expression_moves_param_into_owned_payload(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
    ) -> bool {
        match expr {
            Expression::Identifier { name, .. } => name == param_name,
            Expression::StructLiteral { fields, .. } => fields.iter().any(|(_, value)| {
                self.expression_moves_param_into_owned_payload(value, param_name)
            }),
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements
                .iter()
                .any(|el| self.expression_moves_param_into_owned_payload(el, param_name)),
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let is_lang_payload = Self::call_is_enum_or_lang_payload_constructor(function);
                arguments.iter().enumerate().any(|(i, (_, arg))| {
                    let stores = is_lang_payload
                        || self.call_argument_stores_owned_payload(function, i, arguments.len());
                    if stores {
                        self.expression_moves_param_into_owned_payload(arg, param_name)
                    } else {
                        // Nested `Outer::new(..., Enum::Variant(param), ...)` — registry may
                        // not mark the outer slot as owned, but the inner variant still stores.
                        self.expression_moves_param_into_nested_owned_payload(arg, param_name)
                    }
                })
            }
            Expression::MethodCall {
                method,
                arguments,
                object,
                ..
            } => {
                // Signature-driven: owned formals store the arg. Language-level
                // `Some`/`Ok`/`Err` / PascalCase variant ctors always store.
                let is_lang_payload =
                    crate::analyzer::Analyzer::is_language_level_method_payload_store(method);
                let runtime_key =
                    self.qualified_method_key(None, object, method);
                arguments.iter().enumerate().any(|(i, (_, arg))| {
                    // P3.669: runtime-std shared-ref slots (`json::get` `&Value`) are not
                    // owned payload stores — layered bare `get` Owned stubs must not block
                    // outer formal demotion for loop reuse.
                    let runtime_borrow_slot = runtime_key.contains("::")
                        && crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                            &self.signature_registry,
                            &runtime_key,
                            None,
                            i,
                        );
                    let stores = !runtime_borrow_slot
                        && (is_lang_payload
                            || self.method_call_argument_stores_owned_payload(
                                method,
                                object,
                                i,
                                arguments.len(),
                            ));
                    if stores {
                        self.expression_moves_param_into_owned_payload(arg, param_name)
                    } else {
                        self.expression_moves_param_into_nested_owned_payload(arg, param_name)
                    }
                })
            }
            Expression::Unary { .. } => {
                // Arithmetic / deref on a param is not an owned payload store.
                false
            }
            Expression::Binary {
                op: crate::parser::BinaryOp::Add,
                left,
                ..
            } => {
                // `ItemView { name: name + "" }` stores through owned string concat (make_view).
                matches!(
                    &**left,
                    Expression::Identifier { name, .. } if name == param_name
                )
            }
            Expression::Binary { .. } => {
                // Other binary ops only read the param — not a struct/enum/tuple store.
                false
            }
            Expression::MacroInvocation { name, args, .. } => {
                // Formatting macros only borrow (`format!`, `println!`, …) — not owned
                // payload stores. Treating them as stores forced WJ `string` formals to
                // stay `String` and call sites to emit `"lit".to_string()` (regression-048).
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
                    args.iter()
                        .any(|arg| self.expression_moves_param_into_owned_payload(arg, param_name))
                }
            }
            Expression::Block { statements, .. } => statements.iter().any(|s| match s {
                Statement::Expression { expr, .. }
                | Statement::Return {
                    value: Some(expr), ..
                } => self.expression_moves_param_into_owned_payload(expr, param_name),
                _ => false,
            }),
            _ => false,
        }
    }
}
