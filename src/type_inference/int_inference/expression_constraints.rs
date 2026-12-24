impl IntInference {
    /// A block used as a value (`x += if c { a } else { b }`): its tail is a value of the enclosing
    /// expression, so it is not the function's implicit return (see `value_block_depth`).
    fn collect_value_block_constraints<'ast>(&mut self, statements: &[&'ast Statement<'ast>], return_type: Option<&Type>) {
        self.value_block_depth += 1;
        for stmt in statements {
            self.collect_statement_constraints(stmt, return_type);
        }
        self.value_block_depth -= 1;
    }

    /// Unannotated `let xs = vec![10, 20]` / `[10, 20]` later passed to `Vec<u64>`
    /// MustBe's the identifier (nested width) and MustMatch's it to the collection
    /// expr — but element literals are separate nodes. Unify each element with the
    // collection so callee `Vec<u64>` writes back `_u64`. Language-level
    /// collection homogeneity, not a callee-name heuristic.
    fn unify_collection_element_int_width<'ast>(
        &mut self,
        collection: &Expression<'ast>,
        elements: &[&'ast Expression<'ast>],
    ) {
        let collection_id = self.get_expr_id(collection);
        for elem in elements {
            let elem_id = self.get_expr_id(elem);
            if elem_id != collection_id {
                self.constraints.push(IntConstraint::MustMatch(
                    elem_id,
                    collection_id,
                    "collection element shares inferred integer width".to_string(),
                ));
            }
        }
    }

    fn constrain_call_result_int_type<'ast>(
        &mut self,
        expr: &Expression<'ast>,
        return_type: Option<&Type>,
        reason: &str,
    ) {
        if let Some(int_ty) = return_type.and_then(|t| self.extract_int_type(t)) {
            let id = self.get_expr_id(expr);
            self.constraints
                .push(IntConstraint::MustBe(id, int_ty, reason.to_string()));
        }
    }

    /// `vec![…]` / `[…]` element expressions. Macro name `vec` is the parser's macro
    /// form, not an ownership decision.
    fn collection_element_exprs<'a>(value: &'a Expression<'a>) -> Option<Vec<&'a Expression<'a>>> {
        match value {
            Expression::MacroInvocation {
                name,
                args,
                is_repeat,
                ..
            } if name == "vec" && !*is_repeat => Some(args.to_vec()),
            Expression::Array { elements, .. } => Some(elements.to_vec()),
            _ => None,
        }
    }

    /// Unsuffixed int literals are Windjammer `int` (i64). Suffixed literals keep their suffix.
    fn collection_literal_element_type(value: &Expression<'_>) -> Option<Type> {
        let elems = Self::collection_element_exprs(value)?;
        let first = elems.first()?;
        match first {
            Expression::Literal {
                value: crate::parser::Literal::Int(_),
                ..
            } => Some(Type::Int),
            Expression::Literal {
                value: crate::parser::Literal::IntSuffixed(_, suffix),
                ..
            } => Some(Type::Custom(suffix.clone())),
            _ => None,
        }
    }

    /// Generic element slots (`push(T)` after the receiver is `Vec<int>`) must share
    /// width with the initializer literals. Concrete slots (`insert` index `usize`) stay put.
    fn unify_generic_element_arg_with_collection<'ast>(
        &mut self,
        object: &Expression<'ast>,
        method: &str,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        return_type: Option<&Type>,
    ) {
        let Expression::Identifier { name, .. } = object else {
            return;
        };
        let Some(elem_ids) = self.var_collection_elements.get(name.as_str()).cloned() else {
            return;
        };
        let Some(&elem_id) = elem_ids.first() else {
            return;
        };
        let Some((raw_params, _)) = self.raw_method_param_types(object, method, arguments.len())
        else {
            return;
        };
        let offset = if raw_params.len() == arguments.len() + 1 {
            1
        } else {
            0
        };
        let _ = return_type;
        for (i, (_label, arg)) in arguments.iter().enumerate() {
            let Some(raw) = raw_params.get(i + offset) else {
                continue;
            };
            if !Self::type_is_unsubstituted_generic(raw) {
                continue;
            }
            let arg_id = self.get_expr_id(arg);
            if arg_id != elem_id {
                self.constraints.push(IntConstraint::MustMatch(
                    arg_id,
                    elem_id,
                    "collection element argument shares initializer integer width".to_string(),
                ));
            }
        }
    }

    fn type_is_unsubstituted_generic(ty: &Type) -> bool {
        match ty {
            Type::Custom(n) => {
                n.len() == 1 && n.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            }
            Type::Reference(inner) | Type::MutableReference(inner) => {
                Self::type_is_unsubstituted_generic(inner)
            }
            _ => false,
        }
    }

    /// Registry params before `T`/`V` substitution, so a generic element slot is
    /// distinguishable from a concrete `usize` index.
    fn raw_method_param_types<'ast>(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_count: usize,
    ) -> Option<(Vec<Type>, Option<Type>)> {
        let receiver_type = self.infer_type_from_expression(object)?;
        let (qualified, _) = self.qualified_method_key_and_generics(&receiver_type, method);
        if let Some(sig) = self.function_signatures.get(&qualified) {
            return Some(sig.clone());
        }
        self.function_signatures
            .iter()
            .find(|(func_name, (params, _))| {
                func_name.split("::").last() == Some(method)
                    && (params.len() == arg_count + 1 || params.len() == arg_count)
            })
            .map(|(_, sig)| sig.clone())
    }

    /// The parameter types and the result of a call. In `position.unwrap_or(0 - 1)` the default below zero makes the result
    /// an `int`, as `-1` does.
    fn method_call_signature(
        &self,
        object: &Expression<'_>,
        method: &str,
        arguments: &[(Option<String>, &Expression<'_>)],
        context: Option<&Type>,
    ) -> Option<(Vec<Type>, Option<Type>)> {
        use crate::type_inference::int_conversion_table::IntWidth;
        use crate::type_inference::int_values::{constant, width};
        let signature = self.resolve_method_signature(object, method, arguments.len(), context)?;
        match (method, signature.0.as_slice(), arguments) {
            ("unwrap_or", [index], [(_, default)])
                if width(index) == Some(IntWidth::Usize)
                    && constant(default, &|_| None).is_some_and(|n| n < 0) =>
            {
                Some((vec![Type::Int], Some(Type::Int)))
            }
            _ => Some(signature),
        }
    }

    fn collect_expression_constraints<'ast>(
        &mut self,
        expr: &Expression<'ast>,
        return_type: Option<&Type>,
    ) {
        match expr {
            Expression::Identifier { name, .. } => {
                let id = self.get_expr_id(expr);

                // Unify every use of a local with its declaration value (same as float inference).
                // Indexing still casts to usize in codegen (`maybe_cast_index_to_usize`) — we do
                // not constrain the variable's width to usize here (that broke `acct_idx` vs
                // `len() as int` and emitted `+= 1 as i32` on nested loop counters).
                if let Some(&value_id) = self.var_assignments.get(name.as_str()) {
                    self.constraints.push(IntConstraint::MustMatch(
                        id,
                        value_id,
                        format!("variable {} shares declaration integer width", name),
                    ));
                }

                if let Some(var_type) = self
                    .var_types
                    .get(name)
                    .or_else(|| self.const_types.get(&self.current_file_name, name))
                {
                    if let Some(int_ty) = self.extract_int_type(var_type) {
                        self.constraints.push(IntConstraint::MustBe(
                            id,
                            int_ty,
                            format!("identifier {} type", name),
                        ));
                    }
                }
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.collect_callee_constraints(function, arguments, return_type);

                let func_name = match function {
                    Expression::Identifier { name, .. } => Some(name.clone()),
                    Expression::FieldAccess { object, field, .. } => {
                        // Resolve the object's type name for qualified method lookup.
                        // Handles: identifier.method(), self.field.method(), expr.method()
                        let resolved_type_name =
                            if let Expression::Identifier { name: obj_name, .. } = object {
                                if obj_name.chars().next().is_some_and(|c| c.is_lowercase()) {
                                    if obj_name == "self" {
                                        self.current_impl_type.clone()
                                    } else {
                                        self.var_types.get(obj_name).and_then(|ty| match ty {
                                            Type::Custom(n) => Some(n.clone()),
                                            _ => None,
                                        })
                                    }
                                } else {
                                    Some(obj_name.clone())
                                }
                            } else {
                                // Nested expression (e.g., self.entries.remove) - resolve via type inference
                                self.infer_type_from_expression(object)
                                    .and_then(|ty| match &ty {
                                        Type::Custom(n) => Some(n.clone()),
                                        Type::Parameterized(n, _) => Some(n.clone()),
                                        Type::Vec(_) => Some("Vec".to_string()),
                                        _ => None,
                                    })
                            };
                        resolved_type_name
                            .as_ref()
                            .map(|type_name| format!("{}::{}", type_name, field))
                    }
                    _ => None,
                };

                // TDD FIX: assert_eq/assert_ne - both args must have same int type
                if func_name.as_deref().is_some_and(crate::intrinsics::Intrinsic::is_equality_assertion)
                    && arguments.len() >= 2
                {
                    for (_label, arg) in arguments {
                        self.collect_expression_constraints(arg, return_type);
                    }
                    if let (Some((_, first)), Some((_, second))) =
                        (arguments.first(), arguments.get(1))
                    {
                        let first_id = self.get_expr_id(first);
                        let second_id = self.get_expr_id(second);
                        self.constraints.push(IntConstraint::MustMatch(
                            first_id,
                            second_id,
                            "assert_eq/assert_ne requires both arguments to have same type"
                                .to_string(),
                        ));
                    }
                    return;
                }

                // TDD FIX: Some(expr) with expected Option<T> - constrain argument to T
                // Handles: Node { children: Some(vec![2, 3]) } where children: Option<Vec<int>>
                let arg_expected_type: Option<Type> = if arguments.len() == 1 {
                    if func_name.as_deref() == Some("Some")
                        || func_name.as_deref() == Some("Option::Some")
                    {
                        return_type
                            .and_then(|ty| self.extract_option_inner_type(ty))
                            .or_else(|| {
                                func_name
                                    .as_ref()
                                    .and_then(|name| self.function_signatures.get(name))
                                    .and_then(|(params, _)| params.first())
                                    .and_then(|param_ty| self.extract_option_inner_type(param_ty))
                            })
                    } else {
                        None
                    }
                } else {
                    None
                };

                let func_sig = func_name
                    .as_ref()
                    .and_then(|name| self.function_signatures.get(name).cloned());

                if let Some((param_types, ret)) = func_sig {
                    let param_offset = if param_types.len() == arguments.len() + 1 {
                        1
                    } else {
                        0
                    };
                    for (i, (_label, arg)) in arguments.iter().enumerate() {
                        let arg_ty: Option<&Type> = if i == 0 {
                            arg_expected_type
                                .as_ref()
                                .or_else(|| param_types.get(i + param_offset))
                        } else {
                            param_types.get(i + param_offset)
                        };
                        self.collect_expression_constraints(arg, arg_ty.or(return_type));
                        if let Some(param_type) = param_types.get(i + param_offset) {
                            if let Some(int_ty) = self.extract_nested_int_type(param_type) {
                                let arg_id = self.get_expr_id(arg);
                                self.constraints.push(IntConstraint::MustBe(
                                    arg_id,
                                    int_ty,
                                    format!("parameter {} of function", i),
                                ));
                            }
                        }
                    }
                    self.constrain_call_result_int_type(expr, ret.as_ref(), "function call return");
                } else {
                    for (i, (_label, arg)) in arguments.iter().enumerate() {
                        let arg_ty: Option<&Type> = if i == 0 {
                            arg_expected_type.as_ref()
                        } else {
                            None
                        };
                        self.collect_expression_constraints(arg, arg_ty.or(return_type));
                        // TDD FIX: Add MustBe for argument when we have int type (e.g. Some(42), Option<Option<int>>)
                        if i == 0 {
                            if let Some(ref at) = arg_expected_type {
                                if let Some(int_ty) = self.extract_nested_int_type(at) {
                                    let arg_id = self.get_expr_id(arg);
                                    self.constraints.push(IntConstraint::MustBe(
                                        arg_id,
                                        int_ty,
                                        "Option::Some argument type".to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                self.collect_expression_constraints(object, return_type);

                if let Some((param_types, ret)) =
                    self.method_call_signature(object, method, arguments, return_type)
                {
                    self.apply_method_param_int_constraints(
                        &param_types,
                        arguments,
                        method,
                        return_type,
                    );
                    self.constrain_call_result_int_type(
                        expr,
                        ret.as_ref(),
                        &format!("{method}() return"),
                    );
                    self.unify_generic_element_arg_with_collection(
                        object,
                        method,
                        arguments,
                        return_type,
                    );
                } else {
                    for (_label, arg) in arguments {
                        self.collect_expression_constraints(arg, return_type);
                    }
                }
            }
            Expression::StructLiteral { name, fields, .. } => {
                // Two-phase to avoid borrow checker: collect field types first, then iterate
                let field_data: Vec<(&'ast Expression<'ast>, IntType, String, Option<Type>)> = self
                    .lookup_struct_fields(name)
                    .map_or_else(Vec::new, |struct_fields| {
                        fields
                            .iter()
                            .map(|(field_name, field_expr)| {
                                let field_type = struct_fields.get(field_name).cloned();
                                let (int_ty, reason) = field_type
                                    .as_ref()
                                    .and_then(|ft| {
                                        self.extract_nested_int_type(ft).map(|it| {
                                            (it, format!("struct {}.{}", name, field_name))
                                        })
                                    })
                                    .unwrap_or((IntType::Unknown, String::new()));
                                (*field_expr, int_ty, reason, field_type)
                            })
                            .collect()
                    });
                // The value first, with the field's type, then the declared width: `k: n` (`n: int`, `k: u32`) conflicts as at a `let`.
                for (i, (_, expr)) in fields.iter().enumerate() {
                    let field_type = field_data.get(i).and_then(|(_, _, _, ft)| ft.as_ref());
                    self.collect_expression_constraints(expr, field_type.or(return_type));
                }
                for (field_expr, int_ty, reason, _) in &field_data {
                    if *int_ty != IntType::Unknown {
                        let expr_id = self.get_expr_id(field_expr);
                        self.constraints.push(IntConstraint::MustBe(
                            expr_id,
                            *int_ty,
                            reason.clone(),
                        ));
                    }
                }
            }
            Expression::Binary {
                left, op, right, ..
            } => {
                self.collect_binary_op_constraints(left, *op, right, return_type);
            }
            Expression::Cast {
                expr: inner, type_, ..
            } => {
                // Cast converts between types - do NOT constrain operand to match target
                // (or an outer call-arg / return context like Vec<u8>::push → u8).
                // e.g. ((x >> 40) & 0xff) as u8: mask/shift literals follow i64 peers.
                self.collect_expression_constraints(inner, None);
                // Constrain the cast RESULT to the target type (fixes return type conflicts)
                if let Some(int_ty) = self.extract_int_type(type_) {
                    let cast_id = self.get_expr_id(expr);
                    self.constraints.push(IntConstraint::MustBe(
                        cast_id,
                        int_ty,
                        "cast target type".to_string(),
                    ));
                }
            }
            Expression::Tuple { elements, .. } => {
                if let Some(Type::Tuple(tuple_types)) = return_type {
                    for (i, elem) in elements.iter().enumerate() {
                        if let Some(elem_type) = tuple_types.get(i) {
                            self.collect_expression_constraints(elem, Some(elem_type));
                            if let Some(int_ty) = self.extract_int_type(elem_type) {
                                let elem_id = self.get_expr_id(elem);
                                self.constraints.push(IntConstraint::MustBe(
                                    elem_id,
                                    int_ty,
                                    format!("tuple element {}", i),
                                ));
                            }
                        } else {
                            self.collect_expression_constraints(elem, None);
                        }
                    }
                } else {
                    for elem in elements {
                        self.collect_expression_constraints(elem, None);
                    }
                }
            }
            Expression::Block { statements, .. } => self.collect_value_block_constraints(statements, return_type),
            Expression::FieldAccess { object, .. } => {
                self.collect_expression_constraints(object, return_type);
            }
            Expression::Index { object, index, .. } => {
                // TDD FIX: Vec<T>[idx] should infer result as T, not usize
                // Extract Vec element type and constrain Index result accordingly
                if let Some(object_type) = self.infer_type_from_expression(object) {
                    if let Some(elem_type) = self.extract_vec_element_type(&object_type) {
                        if let Some(int_ty) = self.extract_nested_int_type(&elem_type) {
                            let expr_id = self.get_expr_id(expr);
                            self.constraints.push(IntConstraint::MustBe(
                                expr_id,
                                int_ty,
                                format!("Vec<{:?}> element type", int_ty),
                            ));
                        }
                    }
                }

                // Don't pass return_type to object - Vec has its own type
                self.collect_expression_constraints(object, None);

                // Indexing casts to usize at codegen (`maybe_cast_index_to_usize`); do not force the variable's
                // width to usize — loop counters stay WJ `int`/i64 when compared to `len() as int` (P3.267).
                self.collect_expression_constraints(index, None);
            }
            Expression::Array { elements, .. } => {
                // TDD FIX: [a, b, c] with expected Vec<T> - constrain elements to T
                if let Some(elem_type) =
                    return_type.and_then(|ty| self.extract_vec_element_type(ty))
                {
                    for elem in elements {
                        self.collect_expression_constraints(elem, Some(&elem_type));
                        if let Some(int_ty) = self.extract_nested_int_type(&elem_type) {
                            let elem_id = self.get_expr_id(elem);
                            self.constraints.push(IntConstraint::MustBe(
                                elem_id,
                                int_ty,
                                "array/vec element type".to_string(),
                            ));
                        }
                    }
                } else {
                    for elem in elements {
                        self.collect_expression_constraints(elem, return_type);
                    }
                }
                self.unify_collection_element_int_width(expr, elements);
            }
            Expression::MacroInvocation {
                name,
                args,
                is_repeat,
                ..
            } => {
                // TDD FIX: assert_eq!/assert_ne! - both args must have same int type
                if crate::intrinsics::Intrinsic::is_equality_assertion(name) && args.len() >= 2 {
                    for arg in args {
                        self.collect_expression_constraints(arg, return_type);
                    }
                    let first_id = self.get_expr_id(args[0]);
                    let second_id = self.get_expr_id(args[1]);
                    self.constraints.push(IntConstraint::MustMatch(
                        first_id,
                        second_id,
                        format!("{}! requires both arguments to have same type", name),
                    ));
                    return;
                }
                // TDD FIX: vec![a, b, c] with expected Vec<T> - constrain elements to T
                if *name == "vec" && !*is_repeat {
                    if let Some(elem_type) =
                        return_type.and_then(|ty| self.extract_vec_element_type(ty))
                    {
                        for arg in args {
                            self.collect_expression_constraints(arg, Some(&elem_type));
                            if let Some(int_ty) = self.extract_nested_int_type(&elem_type) {
                                let arg_id = self.get_expr_id(arg);
                                self.constraints.push(IntConstraint::MustBe(
                                    arg_id,
                                    int_ty,
                                    "vec! element type".to_string(),
                                ));
                            }
                        }
                    } else {
                        for arg in args {
                            self.collect_expression_constraints(arg, return_type);
                        }
                    }
                    // Unannotated `let xs = vec![10, 20]` + later `f(xs)` where `f: Vec<u64>`
                    // MustBe's the identifier, not the element literals.
                    self.unify_collection_element_int_width(expr, args);
                } else {
                    for arg in args {
                        self.collect_expression_constraints(arg, return_type);
                    }
                }
            }
            Expression::Unary { .. } | Expression::Closure { .. } => self.collect_unary_or_closure_constraints(expr, return_type),
            Expression::Range { start, end, .. } => {
                // TDD FIX: Ranges like 0..vec.len() should have unified types
                // If end is .len() (returns usize), constrain start to usize
                // Otherwise, unify both expressions to the same type

                // Collect constraints from both expressions
                self.collect_expression_constraints(start, return_type);
                self.collect_expression_constraints(end, return_type);

                // Check if end returns usize (e.g. .len()) — constrain start to match
                let end_returns_usize = self.method_call_returns_usize(end);

                if end_returns_usize {
                    // Constrain start to usize to match .len()
                    let start_id = self.get_expr_id(start);
                    self.constraints.push(IntConstraint::MustBe(
                        start_id,
                        IntType::Usize,
                        "range start must match .len() return type (usize)".to_string(),
                    ));
                } else {
                    // General case: unify both sides of range
                    let start_id = self.get_expr_id(start);
                    let end_id = self.get_expr_id(end);
                    self.constraints.push(IntConstraint::MustMatch(
                        start_id,
                        end_id,
                        "range bounds must have same type".to_string(),
                    ));
                }
            }
            _ => {}
        }
    }
}
