//! Data structure expression generation
//!
//! Handles generation of:
//! - Tuples
//! - Arrays
//! - Maps
//! - Struct literals
//! - Index operations
//! - Field access

use crate::parser::{Expression, Literal, Type};

use super::{ast_utilities, float_type_utilities, string_utilities, CodeGenerator};

impl<'ast> CodeGenerator<'ast> {
    /// Coerce a string literal into a unit enum variant path when the field type is an enum
    /// that declares that variant (`"GET"` → `HttpMethod::GET`). Registry-driven only.
    pub(in crate::codegen::rust) fn coerce_string_literal_to_unit_enum_variant(
        &self,
        expr: &Expression<'ast>,
        field_ty: &Type,
    ) -> Option<String> {
        let lit = match expr {
            Expression::Literal {
                value: Literal::String(s),
                ..
            } => s.as_str(),
            _ => return None,
        };
        let enum_name = match field_ty {
            Type::Custom(n) => n.as_str(),
            Type::Reference(inner) | Type::MutableReference(inner) => match inner.as_ref() {
                Type::Custom(n) => n.as_str(),
                _ => return None,
            },
            _ => return None,
        };
        // Exact variant name, then ASCII-uppercase (HTTP method literals).
        let upper = lit.to_ascii_uppercase();
        for candidate in [lit, upper.as_str()] {
            if candidate.is_empty()
                || !candidate
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            {
                continue;
            }
            let key = format!("{enum_name}::{candidate}");
            if self
                .enum_variant_types
                .get(&key)
                .is_some_and(|payload| payload.is_empty())
            {
                // Prefer FQ path for stdlib enums so `use std::http::ServerRequest`
                // alone still resolves `HttpMethod::GET` without a sibling import.
                if let Some(fq_enum) = self.stdlib_type_rust_paths.get(enum_name) {
                    return Some(format!("{fq_enum}::{candidate}"));
                }
                return Some(key);
            }
        }
        None
    }

    /// Slot types of the tuple literal about to be generated: the enclosing list element or sibling match arm
    /// first, then the function's return type, then the call-argument formal. The list-element slots are
    /// returned too so the caller can restore them for the next element.
    fn tuple_literal_slot_types(&mut self) -> (Option<Vec<Type>>, Option<Vec<Type>>) {
        let return_tuple_types = match &self.current_function_return_type {
            Some(Type::Tuple(types)) => Some(types.clone()),
            Some(Type::Result(ok, _)) => match ok.as_ref() {
                Type::Tuple(types) => Some(types.clone()),
                _ => None,
            },
            Some(Type::Parameterized(name, args)) if name == "Result" => {
                args.first().and_then(|t| match t {
                    Type::Tuple(types) => Some(types.clone()),
                    _ => None,
                })
            }
            Some(Type::Option(inner)) => match inner.as_ref() {
                Type::Tuple(types) => Some(types.clone()),
                _ => None,
            },
            _ => None,
        };
        // call-arg expected type drives slot ownership like return types do
        let call_arg_tuple_types = match &self.call_arg_expected_type {
            Some(Type::Tuple(types)) => Some(types.clone()),
            Some(Type::Reference(inner) | Type::MutableReference(inner)) => match inner.as_ref() {
                Type::Tuple(types) => Some(types.clone()),
                _ => None,
            },
            _ => None,
        };
        // slots from the enclosing list element / sibling match arm win; nested tuples do not inherit them
        let list_ctx = self.idiom.list_elem_tuple_slots.take();
        (self.idiom.expected_tuple_slots.take().or(list_ctx.clone()).or(return_tuple_types).or(call_arg_tuple_types), list_ctx)
    }

    /// `e` is a bare binding of a Copy type bound by reference (a payload bound through a by-reference match) emitted as `name`, placed in a slot that is not declared a reference: it needs a deref.
    fn copy_binding_is_reference_in_value_slot(&self, e: &Expression<'ast>, emitted: &str, slot: Option<&Type>) -> bool {
        let Expression::Identifier { name, .. } = e else { return false };
        if emitted != name || slot.is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_))) {
            return false;
        }
        // a name in `borrowed_iterator_vars` is bound by reference whatever type the payload is recorded with
        self.borrowed_iterator_vars.contains(name)
            && self.local_var_types.get(name).is_some_and(|t| {
                let inner = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                self.is_type_copy(inner) && !crate::codegen::rust::string_utilities::type_is_owned_string(inner)
            })
    }

    pub(in crate::codegen::rust) fn generate_tuple(
        &mut self,
        elements: &[&Expression<'ast>],
    ) -> String {
        let (tuple_slot_types, list_ctx) = self.tuple_literal_slot_types();

        // Peer-drive bare int literals from sibling non-literal slots (match-arm
        // unification). Without this, `(true, *v)` vs `(false, 0)` emits `0_i32`
        // while `*v` is `i64` (HashMap<string, int> get None arm).
        // A negation of an int literal is not an independent typed slot. Its
        // inferred type defaults to WJ `int` and would stamp a sibling `0_i64`
        // while the negation itself emits `i32`.
        let peer_int_target: Option<Type> = elements
            .iter()
            .find_map(|e| {
                if matches!(
                    e,
                    Expression::Literal {
                        value: crate::parser::Literal::Int(_)
                            | crate::parser::Literal::IntSuffixed(_, _),
                        ..
                    }
                ) || Self::expr_is_negated_int_literal(e)
                {
                    return None;
                }
                let ty = self.infer_expression_type(e)?;
                match &ty {
                    Type::Int => Some(Type::Int),
                    Type::Custom(n) if n == "int" || n == "i64" => Some(Type::Int),
                    Type::Int32 => Some(Type::Int32),
                    Type::Custom(n) if n == "i32" => Some(Type::Int32),
                    Type::Uint => Some(Type::Uint),
                    Type::Custom(n) if n == "u32" => Some(Type::Uint),
                    _ => None,
                }
            })
            .or_else(|| {
                // Nested `(bool, int)` into a let (not the fn return tuple): prefer WJ
                // `int`/`i64` when the enclosing return type contains that width.
                fn tuple_contains(t: &Type, pred: &dyn Fn(&Type) -> bool) -> bool {
                    match t {
                        Type::Tuple(ts) => ts.iter().any(|x| tuple_contains(x, pred)),
                        Type::Result(ok, _) | Type::Option(ok) => tuple_contains(ok, pred),
                        Type::Parameterized(name, args) if name == "Result" => {
                            args.first().is_some_and(|x| tuple_contains(x, pred))
                        }
                        other => pred(other),
                    }
                }
                let ret = self.current_function_return_type.as_ref()?;
                let has_i64 = tuple_contains(ret, &|t| {
                    matches!(t, Type::Int)
                        || matches!(t, Type::Custom(n) if n == "int" || n == "i64")
                });
                let has_i32 = tuple_contains(ret, &|t| {
                    matches!(t, Type::Int32) || matches!(t, Type::Custom(n) if n == "i32")
                });
                if has_i64 {
                    Some(Type::Int)
                } else if has_i32 {
                    Some(Type::Int32)
                } else {
                    None
                }
            });

        let expr_strs: Vec<String> = elements
            .iter()
            .enumerate()
            .map(|(i, e)| {
                // Tuple elements are owned values unless the slot type is a reference.
                // Index of `Vec<String>` must clone (`parts[0].clone()`), not move or
                // strip `&parts[0]` back to a move (E0507).
                let expects_ref = tuple_slot_types
                    .as_ref()
                    .and_then(|types| types.get(i))
                    .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)));
                let prev_owned = self.in_owned_value_context;
                if !expects_ref {
                    self.in_owned_value_context = true;
                }
                let prev_int_target = self.assignment_int_target_type.clone();
                let is_bare_int_lit = matches!(
                    e,
                    Expression::Literal {
                        value: crate::parser::Literal::Int(_),
                        ..
                    }
                ) || Self::expr_is_negated_int_literal(e);
                if is_bare_int_lit {
                    if let Some(slot_ty) = tuple_slot_types
                        .as_ref()
                        .and_then(|types| types.get(i))
                        .cloned()
                        .or_else(|| peer_int_target.clone())
                    {
                        if matches!(
                            slot_ty,
                            Type::Int
                                | Type::Int32
                                | Type::Uint
                                | Type::Custom(_)
                        ) {
                            self.assignment_int_target_type = Some(slot_ty);
                        }
                    }
                }
                let mut s = self.generate_expression(e);
                self.assignment_int_target_type = prev_int_target;
                self.in_owned_value_context = prev_owned;
                // Belt-and-suspenders: numeric inference may still stamp `_i32` on bare
                // zeros in nested `(bool, int)` arms; rewrite when WJ int is expected.
                if is_bare_int_lit {
                    let prefer_i64 = matches!(peer_int_target, Some(Type::Int))
                        || tuple_slot_types.as_ref().and_then(|t| t.get(i)).is_some_and(
                            |t| {
                                matches!(t, Type::Int)
                                    || matches!(t, Type::Custom(n) if n == "int" || n == "i64")
                            },
                        );
                    if prefer_i64 {
                        if let Some(digits) = s.strip_suffix("_i32") {
                            if digits.chars().all(|c| c.is_ascii_digit() || c == '-') {
                                s = format!("{digits}_i64");
                            }
                        }
                    }
                }
                if let Some(ref tuple_types) = tuple_slot_types {
                    if let Some(expected) = tuple_types.get(i) {
                        if !matches!(expected, Type::Reference(_) | Type::MutableReference(_))
                            && !matches!(e, Expression::Index { .. })
                        {
                            if let Some(stripped) = s.strip_prefix("&mut ") {
                                s = stripped.to_string();
                            } else if let Some(stripped) = s.strip_prefix("& ") {
                                s = stripped.to_string();
                            } else if s.starts_with('&') && !s.starts_with("&&") {
                                s = s[1..].trim_start().to_string();
                            }
                        }
                    }
                }
                if matches!(
                    e,
                    Expression::Literal {
                        value: crate::parser::Literal::String(_),
                        ..
                    }
                ) {
                    let needs_owned = tuple_slot_types
                        .as_ref()
                        .and_then(|types| types.get(i))
                        .is_some_and(crate::codegen::rust::types::is_windjammer_text_type);
                    if needs_owned
                        && !crate::codegen::rust::string_utilities::already_owned_string_expr(&s)
                    {
                        s = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(&s);
                    }
                }
                if !s.ends_with(".clone()")
                    && !crate::codegen::rust::literals::is_already_owned_string(&s)
                {
                    let ty = self.infer_expression_type(e);
                    // `match_arm_bindings` are owned payloads (ref arms live in
                    // `borrowed_iterator_vars`). Do not force `.clone()` on Copy f32/i32
                    // match bindings into return tuples.
                    let is_borrowed_binding = matches!(
                        e,
                        Expression::Identifier { name, .. }
                            if self.borrowed_iterator_vars.contains(name)
                                || self.identifier_already_ref(name)
                                || self.local_var_types.get(name).is_some_and(|t| {
                                    matches!(t, Type::Reference(_) | Type::MutableReference(_))
                                })
                    );
                    let needs_clone = is_borrowed_binding
                        || ty.as_ref().is_some_and(|t| match t {
                            Type::Reference(inner) => !self.is_type_copy(inner),
                            Type::MutableReference(inner) => !self.is_type_copy(inner),
                            Type::Option(inner)
                                if matches!(inner.as_ref(), Type::MutableReference(_)) =>
                            {
                                false
                            }
                            _ => false,
                        })
                        || matches!(e, Expression::Identifier { name, .. }
                        if self.auto_clone_analysis.as_ref().is_some_and(|a| {
                            // Statement-local only — `needs_clone_anywhere` falsely clones
                            // the final move after an earlier cloned move
                            // (`copy_key_bytes(key.clone()); push((key, value))`).
                            a.needs_clone(name, self.current_statement_idx).is_some()
                        })
                            && !self.param_used_in_prior_field_extract_call(name)
                        && !matches!(
                            self.infer_expression_type(e),
                            Some(Type::Reference(_)) | Some(Type::MutableReference(_))
                        ));
                    if needs_clone {
                        let is_copy = ty.as_ref().is_some_and(|t| {
                            let pointee = match t {
                                Type::Reference(inner) | Type::MutableReference(inner) => {
                                    inner.as_ref()
                                }
                                other => other,
                            };
                            self.is_type_copy(pointee)
                        }) || matches!(
                            e,
                            Expression::Identifier { name, .. }
                                if self.binding_is_copy_pass_by_value_scalar(name)
                        );
                        if !is_copy {
                            s = format!("{}.clone()", s);
                        } else if self.copy_binding_is_reference_in_value_slot(e, &s, tuple_slot_types.as_deref().and_then(|t| t.get(i))) {
                            // A Copy payload bound by `match &place { V(r) => (r, 0.0) }` is a `&f32`: the tuple slot
                            // holds the value.
                            s = format!("*{s}");
                        }
                    } else if !self.suppress_borrowed_clone {
                        // Also clone non-Copy field accesses through references
                        // (e.g. from_stack.item.id where from_stack is behind &)
                        if let Expression::FieldAccess { object, .. } = e {
                            let root_is_ref = self.field_access_root_is_behind_reference(object);
                            if root_is_ref {
                                let is_copy = ty.as_ref().is_some_and(|t| self.is_type_copy(t));
                                if !is_copy {
                                    s = format!("{}.clone()", s);
                                }
                            }
                        } else if let Expression::Index { object, .. } = e {
                            let root_is_ref = self.field_access_root_is_behind_reference(object)
                                || matches!(
                                    object,
                                    Expression::FieldAccess { .. }
                                        if self.field_access_root_is_behind_reference(object)
                                );
                            if root_is_ref {
                                let is_copy = ty.as_ref().is_some_and(|t| self.is_type_copy(t));
                                if !is_copy && !s.ends_with(".clone()") {
                                    s = format!("{}.clone()", s);
                                }
                            }
                        }
                    }
                    // Owned `string` tuple slots: demoted `&str` params must use
                    // `.to_string()`, not `.clone()` (clone of `&str` stays `&str`).
                    let slot_is_owned_string = tuple_slot_types
                        .as_ref()
                        .and_then(|types| types.get(i))
                        .is_some_and(crate::codegen::rust::types::is_windjammer_text_type);
                    if slot_is_owned_string {
                        crate::codegen::rust::string_utilities::rewrite_borrowed_str_clone_to_to_string(
                            &mut s,
                            e,
                            &self.emitted_rust_ref_formals,
                            &self.current_function_params,
                        );
                        // Demoted params that skipped auto-clone (Copy `&str`) still need own.
                        if !crate::codegen::rust::string_utilities::already_owned_string_expr(&s) {
                            if let Expression::Identifier { name, .. } = e {
                                let demoted_text = (self.emitted_rust_ref_formals.contains(name)
                                    || self.inferred_borrowed_params.contains(name)
                                    || self.str_ref_optimized_params.contains(name)
                                    || self.identifier_already_ref(name))
                                    && self.current_function_params.iter().any(|p| {
                                        p.name == *name
                                            && crate::codegen::rust::types::is_windjammer_text_type(
                                                &p.type_,
                                            )
                                    });
                                if demoted_text {
                                    s = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                                        &s,
                                    );
                                }
                            }
                        }
                    }
                }
                if matches!(
                    e,
                    Expression::Identifier { .. } | Expression::FieldAccess { .. }
                ) {
                    s = self.clone_non_copy_ref_binding_for_struct_field(e, &s);
                }
                self.copy_if_read_again_at(e, s, super::move_at_last_use::MoveSite::Element) // CLONE-USE-AFTER-MOVE: a tuple slot consumes its element
            })
            .collect();
        self.idiom.list_elem_tuple_slots = list_ctx;
        format!("({})", expr_strs.join(", "))
    }

    pub(in crate::codegen::rust) fn generate_map_literal(
        &mut self,
        pairs: &[(&Expression<'ast>, &Expression<'ast>)],
    ) -> String {
        if pairs.is_empty() {
            "std::collections::HashMap::new()".to_string()
        } else {
            let entries_str: Vec<String> = pairs
                .iter()
                .map(|(k, v)| {
                    let key_str = self.generate_expression(k);
                    let val_str = self.generate_expression(v);
                    format!("({}, {})", key_str, val_str)
                })
                .collect();
            format!(
                "std::collections::HashMap::from([{}])",
                entries_str.join(", ")
            )
        }
    }

    fn expr_is_negated_int_literal(expr: &Expression<'_>) -> bool {
        matches!(
            expr,
            Expression::Unary {
                op: crate::parser::UnaryOp::Neg,
                operand,
                ..
            } if matches!(
                operand,
                Expression::Literal {
                    value: Literal::Int(_),
                    ..
                }
            )
        )
    }

    /// `[(-1, 0), (1, 0), …]` — every slot is an unsuffixed int literal (or its negation).
    pub(in crate::codegen::rust) fn array_is_int_literal_tuples(value: &Expression<'_>) -> bool {
        let Expression::Array { elements, .. } = value else {
            return false;
        };
        !elements.is_empty()
            && elements.iter().all(|elem| match elem {
                Expression::Tuple {
                    elements: slots, ..
                } => slots.iter().all(|slot| {
                    matches!(
                        slot,
                        Expression::Literal {
                            value: Literal::Int(_),
                            ..
                        }
                    ) || Self::expr_is_negated_int_literal(slot)
                }),
                _ => false,
            })
    }

    pub(in crate::codegen::rust) fn generate_array(&mut self, elements: &[&Expression<'ast>]) -> String {
        let slots = self.idiom.list_elem_tuple_slots.take().or_else(|| self.return_or_argument_element_tuple_slots(elements));
        let outer = std::mem::replace(&mut self.idiom.list_elem_tuple_slots, slots);
        let generated = self.generate_array_elements(elements);
        self.idiom.list_elem_tuple_slots = outer;
        generated
    }

    fn generate_array_elements(&mut self, elements: &[&Expression<'ast>]) -> String {
        use crate::parser::Literal;
        // ADR-0014: `[a, b]` is the list literal. It lowers to a growable `Vec` when the context
        // determines a list (`let x = [..]`, a `Vec` struct field), exactly like `vec![a, b]`.
        // A list literal in argument position takes the formal's type (`Vec<T>` / `&Vec<T>`).
        let arg_expects_vec = self
            .call_arg_expected_type
            .as_ref()
            .is_some_and(crate::type_classification::type_is_vec_container);
        // A struct field declared as a fixed array (`sh: [f32; 9]`) keeps the array literal, also inside a list literal.
        if !elements.is_empty()
            && self.struct_array_field_element_type().is_none()
            && (self.array_literal_as_list
                || self.struct_field_expects_vec()
                || arg_expects_vec
                || self.idiom.return_position_list_literals.contains(&(elements.as_ptr() as usize))
                || self.idiom.declared_let_list_literals.contains(&(elements.as_ptr() as usize)))
        {
            let prev = self.array_literal_as_list;
            self.array_literal_as_list = true; // nested literals are lists too
            let generated = self.generate_macro_invocation(
                false,
                "vec",
                elements,
                &crate::parser::MacroDelimiter::Brackets,
            );
            self.array_literal_as_list = prev;
            return generated;
        }
        let prev_list = std::mem::replace(&mut self.array_literal_as_list, false);
        let expected_elem_ty = self.struct_array_field_element_type();
        let expr_strs: Vec<String> = elements
            .iter()
            .map(|e| {
                let mut s = self.generate_expression(e);
                if let Some(ref exp_ty) = expected_elem_ty {
                    if let Some(actual_ty) = self.infer_expression_type(e) {
                        let skip_float_literal = matches!(
                            e,
                            Expression::Literal {
                                value: Literal::Float(_),
                                ..
                            }
                        );
                        if !skip_float_literal {
                            if let Some(cast) = float_type_utilities::float_array_elem_cast_target(
                                exp_ty, &actual_ty,
                            ) {
                                s = format!("({} as {})", s, cast);
                            }
                        }
                    }
                }
                // CLONE-USE-AFTER-MOVE: an array slot consumes its element, as a `vec!` slot does.
                if matches!(e, Expression::FieldAccess { .. }) {
                    s = self.copy_if_read_again_at(e, s, super::move_at_last_use::MoveSite::Element);
                }
                s
            })
            .collect();
        self.array_literal_as_list = prev_list;

        // WINDJAMMER PHILOSOPHY: Array literal syntax determines Rust output.
        //
        // In WJ, `[a, b, c]` is a fixed-size array literal → generates `[a, b, c]` in Rust.
        // In WJ, `vec![a, b, c]` is an explicit Vec constructor → generates `vec![a, b, c]`.
        //
        // Empty arrays `[]` remain `vec![]` because Rust's empty `[]` can't infer its type.
        //
        // This distinction is critical: `painter.line_segment([p1, p2], stroke)` expects
        // `[Pos2; 2]`, not `Vec<Pos2>`. The developer chose `[...]` syntax intentionally.
        if elements.is_empty() {
            // Empty array [] → vec![] (Vec::new())
            // Rust's [] is a fixed-size array and can't infer type from later usage.
            "vec![]".to_string()
        } else {
            // Non-empty array literals: generate fixed-size array [a, b, c]
            // The developer uses `vec![...]` macro syntax when Vec is needed.
            format!("[{}]", expr_strs.join(", "))
        }
    }

    pub(in crate::codegen::rust) fn generate_field_access(
        &mut self,
        object: &Expression<'ast>,
        field: &str,
        expr_to_generate: &Expression<'ast>,
    ) -> String {
        // FIELD CHAIN OPTIMIZATION: If we're accessing a Copy sub-field,
        // suppress borrowed-iterator cloning on the intermediate object.
        // In Rust, (&enemy).velocity.y works fine through auto-deref.
        let field_is_copy_by_type = self
            .infer_expression_type(expr_to_generate)
            .as_ref()
            .is_some_and(|t| self.is_type_copy(t));

        let prev_suppress = self.suppress_borrowed_clone;
        let prev_field_access = self.in_field_access_object;
        if field_is_copy_by_type {
            self.suppress_borrowed_clone = true;
        }
        // Suppress Vec index clone when we're just accessing a field
        // e.g., players[i].score → no need to clone the whole Player
        self.in_field_access_object = true;
        let obj_str = self.generate_expression_with_precedence(object);
        let obj_str = self.peel_mut_scalar_read(object, obj_str);
        self.in_field_access_object = prev_field_access;
        self.suppress_borrowed_clone = prev_suppress;

        // Determine if this is a module/type path (::) or field access (.)
        // Check the object to decide:
        let separator = match object {
            // a declared constant is a value however it is spelled: `ORIGIN.x`, `shapes::ORIGIN.x`
            Expression::Identifier { name, .. } if self.named_module_const_type(name).is_some() => ".",
            Expression::Identifier { name, .. }
                if name.contains("::")
                    || (!name.is_empty() && name.chars().next().unwrap().is_uppercase())
                    || self.identifier_is_static_call_root(name) =>
            {
                "::" // Module path: std::fs, mime::CONST, Type::assoc
            }
            Expression::FieldAccess { .. }
                // Check if this is a module path or a field chain
                // If the object string contains ::, it's a module path
                if obj_str.contains("::") => {
                    "::" // Module path: std::fs::File
                }
            _ => ".", // Actual field access (e.g., config.field)
        };

        let base_expr = format!("{}{}{}", obj_str, separator, field);

        // unit enum constructors (`None`, `Value::None`) are not bindings.
        if field == "None" || base_expr.ends_with("::None") {
            return base_expr;
        }

        // `Named { tags: BASE.tags }`: a constant's field is copied out of the `static` that holds the constant
        let reads_in_place = self.in_field_access_object
            || self.in_borrow_context
            || self.in_explicit_clone_call
            || self.suppress_borrowed_clone
            || self.generating_assignment_target;
        if !field_is_copy_by_type
            && !reads_in_place
            && self.extract_root_identifier(object).is_some_and(|root| self.names_const_built_once(&root))
        {
            return format!("{base_expr}.clone()");
        }

        // CLONE-BORROWED-TO-OWNED: a returned field of a parameter is decided by the IR fact alone.
        if let Some(clone) = self.returned_field_clone(expr_to_generate) {
            return if clone { format!("{base_expr}.clone()") } else { base_expr };
        }

        // AUTO-CLONE: Check if this field access needs to be cloned
        // Extract the full path (e.g., "config.paths")
        // CRITICAL: Never clone assignment targets (left side of `=`)
        // e.g., `emitter.lifetime = 1.0` must NOT become `emitter.clone().lifetime = 1.0`
        // DOUBLE-CLONE FIX: Skip auto-clone when we're inside an explicit .clone() call
        // The source already has .clone(), so we must not add another one.
        // METHOD RECEIVER / FOR-LOOP FIX: Skip auto-clone when in a method receiver
        // or for-loop iterable context. Rust auto-borrows method receivers (&self),
        // and for-loops iterate by reference with `&`. Cloning is unnecessary and
        // breaks for Vec<Box<dyn Trait>> or Vec<T> where T may not be Clone.
        if !self.generating_assignment_target
            && !self.in_explicit_clone_call
            && !self.in_field_access_object
            && !self.suppress_borrowed_clone
        {
            if let Some(path) = ast_utilities::extract_field_access_path(expr_to_generate) {
                if let Some(ref analysis) = self.auto_clone_analysis {
                    if analysis
                        .needs_clone(&path, self.current_statement_idx)
                        .is_some()
                    {
                        // Skip .clone() for Copy types (f32, i32, bool, etc.)
                        // They are implicitly copied — .clone() is unnecessary noise.
                        let is_copy = self
                            .infer_expression_type(expr_to_generate)
                            .as_ref()
                            .is_some_and(|t| self.is_type_copy(t));
                        if !is_copy {
                            return format!("{}.clone()", base_expr);
                        }
                    }
                }
            }
        }

        // BORROWED ITERATOR: If accessing fields through a borrowed iterator variable,
        // we need to clone non-Copy fields since we can't move out of a reference
        // BUT: Don't clone for assignment targets (left side of =)
        // AND: Don't clone when a parent FieldAccess is reading a Copy sub-field
        //      (e.g., bullet.velocity.y → .y is Copy, so no need to clone velocity)
        // AND: Don't clone when inside an explicit .clone() call (prevents double clone)
        // AND: Don't clone when this is an intermediate object in a field access chain
        //      (e.g., stack.item.stats.armor → don't clone item, Rust auto-derefs through &)
        // AND: Don't clone in borrow context (&recipe.ingredients → reference is sufficient)
        // TDD FIX: Don't clone when generating call arguments (Call handler applies ownership)
        // WINDJAMMER PHILOSOPHY: type-driven Copy detection only — never field-name lists.
        // P3.614: use move-out Copy check — `&String` is Copy as a reference but moving
        // `String` out of `&(String,…)` still needs `.clone()` (is_type_copy(Reference)
        // would skip incorrectly when wrap typed fields as `&T`).
        if !self.generating_assignment_target
            && !self.suppress_borrowed_clone
            && !self.in_explicit_clone_call
            && !self.in_field_access_object
            && !self.in_borrow_context
            && !self.in_call_argument_generation
            && !self.in_user_written_closure
        {
            if let Expression::Identifier { name: var_name, .. } = object {
                let object_is_shared_ref = self.borrowed_iterator_vars.contains(var_name)
                    || self.local_var_types.get(var_name).is_some_and(|t| {
                        matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    });
                if object_is_shared_ref {
                    let can_copy_move_out = self
                        .infer_expression_type(expr_to_generate)
                        .as_ref()
                        .is_some_and(|t| self.is_copy_move_out_type(t));

                    if !can_copy_move_out && !base_expr.ends_with(".clone()") {
                        return format!("{}.clone()", base_expr);
                    }
                }
            }
        }

        // Borrowed param field clone: when accessing param.field on a borrowed
        // parameter (&self or any &T param), non-Copy types can't be moved
        // out of the reference — auto-clone.
        // Skip in comparison contexts — refs compare fine without cloning.
        if !self.generating_assignment_target
            && !self.in_explicit_clone_call
            && !self.in_field_access_object
            && !self.in_borrow_context
            && !self.suppress_borrowed_clone
            && !self.in_user_written_closure
        {
            if let Expression::Identifier { name: obj_name, .. } = object {
                if self.inferred_borrowed_params.contains(obj_name.as_str())
                    || self.emitted_rust_ref_formals.contains(obj_name)
                {
                    let field_is_copy = if obj_name == "self" && self.in_impl_block {
                        self.current_struct_name
                            .as_ref()
                            .and_then(|sn| self.lookup_struct_field_types(sn.as_str()))
                            .and_then(|fields| fields.get(field))
                            .is_some_and(|ty| self.is_type_copy(ty))
                    } else {
                        self.infer_expression_type(expr_to_generate)
                            .as_ref()
                            .is_some_and(|t| self.is_copy_move_out_type(t))
                    };
                    if !field_is_copy && !base_expr.ends_with(".clone()") {
                        return format!("{}.clone()", base_expr);
                    }
                }
            }
        }

        // VEC INDEX FIELD ACCESS: When accessing a non-Copy field through Vec
        // indexing (e.g., choices[i].text), Rust can't move out of a Vec element.
        // The Index handler suppresses its own borrow/clone when in_field_access_object
        // is true (correct for Copy fields like .score), but for non-Copy fields
        // like String, the resulting expression `vec[i].text` is still a move.
        // Fix: clone the field access result when the field type is non-Copy.
        // comparisons set `suppress_borrowed_clone` — `String`/`&str`
        // PartialEq works on refs, so `.key.clone() == key` is noise.
        if !self.generating_assignment_target
            && !self.in_explicit_clone_call
            && !self.in_field_access_object
            && !self.in_borrow_context
            && !self.suppress_borrowed_clone
        {
            let object_has_index = matches!(object, Expression::Index { .. })
                || matches!(object, Expression::FieldAccess { object: inner, .. }
                    if matches!(&**inner, Expression::Index { .. }));

            if object_has_index && !field_is_copy_by_type {
                return format!("{}.clone()", base_expr);
            }
        }

        // Reference binding field access: `let step = &items[i]; step.str_value` in owned contexts.
        if !self.generating_assignment_target
            && !self.in_explicit_clone_call
            && !self.in_field_access_object
            && !self.in_borrow_context
            && !self.in_user_written_closure
            && !self.suppress_borrowed_clone
            && (self.in_call_argument_generation
                || self.in_struct_literal_field
                || self.in_owned_value_context)
            && self.field_access_root_is_behind_reference(expr_to_generate)
            && !field_is_copy_by_type
            && !base_expr.ends_with(".clone()")
        {
            return format!("{}.clone()", base_expr);
        }

        // Module `pub const FOO: string` via static path (`mime::APPLICATION_JSON`).
        if (self.in_owned_value_context || self.in_match_arm_needing_string)
            && self.module_string_consts.contains(field)
            && !base_expr.ends_with(".to_string()")
        {
            return format!("{}.to_string()", base_expr);
        }

        base_expr
    }

    /// Generate code for struct literal expression Struct { field: value }
    /// Handles string coercion, field shorthand, auto-clone for borrowed self
    /// Integer width a field of the struct literal being generated imposes on its value's literals.
    fn struct_literal_field_int_target(&self, field_name: &str) -> Option<crate::parser::Type> {
        let struct_name = self.current_struct_literal_name.as_deref()?;
        let field_type = self.lookup_struct_field_types(struct_name)?.get(field_name)?.clone();
        Self::assignment_target_needs_int_codegen_context(&field_type).then_some(field_type)
    }

    pub(in crate::codegen::rust) fn generate_struct_literal(
        &mut self,
        name: &str,
        fields: &[(String, &Expression<'ast>)],
    ) -> String {
        use crate::parser::{Literal, Type};

        // PHASE 3 OPTIMIZATION: Check if we have optimization hints for this struct
        let _has_optimization_hint = self.struct_mapping_hints.get(name);

        // CONTEXT-SENSITIVE INFERENCE: Set struct literal context for float type inference
        let prev_struct_name = self.current_struct_literal_name.clone();
        self.current_struct_literal_name = Some(name.to_string());

        let identifier_usage_counts =
            crate::codegen::rust::expression_helpers::count_identifier_usages_in_fields(fields);

        // Generate field assignments
        let field_str: Vec<String> = fields
            .iter()
            .map(|(field_name, expr)| {
                // STRUCT LITERAL CONTEXT: Array literals in struct fields should use
                // fixed-size [...] syntax, not vec![...], because struct fields have
                // explicit type annotations (e.g., position: [f32; 3]).
                let prev_in_struct_field = self.in_struct_literal_field;
                let prev_field_name = self.current_struct_field_name.clone();
                self.in_struct_literal_field = true;
                self.current_struct_field_name = Some(field_name.to_string());

                // WINDJAMMER PHILOSOPHY: Auto-convert string literals to String
                // In Windjammer, `string` type is always owned (maps to Rust String)
                // So string literals in struct fields should be converted automatically.
                // Set coercion flag BEFORE generation so nested expressions (if-else
                // branches, match arms, blocks) also coerce their string literals.
                let prev_coerce = self.coerce_string_literals_to_owned;
                self.coerce_string_literals_to_owned = true;
                let prev_expr_ctx = self.in_expression_context;
                self.in_expression_context = true;
                let prev_struct_assign_int = self.assignment_int_target_type.take();
                self.assignment_int_target_type = self.struct_literal_field_int_target(field_name);
                let mut expr_str = { let v = self.generate_expression(expr); self.copy_if_read_again_at(expr, v, super::move_at_last_use::MoveSite::Element) };
                expr_str = self.store_into_struct_field(field_name, expr, expr_str); // stored_callables
                self.assignment_int_target_type = prev_struct_assign_int;
                self.in_expression_context = prev_expr_ctx;
                self.coerce_string_literals_to_owned = prev_coerce;

                if let Some(struct_name) = self.current_struct_literal_name.as_deref() {
                    if let Some(field_types) = self.lookup_struct_field_types(struct_name) {
                        if let Some(field_type) = field_types.get(field_name) {
                            self.coerce_struct_field_value(expr, &mut expr_str, field_type);
                            self.convert_into_declared_field(&mut expr_str, expr, field_type);
                        }
                    }
                }

                // Restore previous context
                self.in_struct_literal_field = prev_in_struct_field;
                self.current_struct_field_name = prev_field_name;

                // Auto-convert direct string literals that weren't already coerced.
                // Enum unit-variant fields (`method: HttpMethod`) coerce `"GET"` → `HttpMethod::GET`
                // via the enum variant registry — never hardcode enum/method names.
                if matches!(
                    expr,
                    Expression::Literal {
                        value: Literal::String(_),
                        ..
                    }
                ) {
                    let struct_name = self.current_struct_literal_name.as_deref().unwrap_or("");
                    let enum_coerce = self
                        .lookup_struct_field_types(struct_name)
                        .and_then(|fields| fields.get(field_name))
                        .and_then(|field_ty| {
                            self.coerce_string_literal_to_unit_enum_variant(expr, field_ty)
                        });
                    if let Some(variant_path) = enum_coerce {
                        expr_str = variant_path;
                    } else if !string_utilities::already_owned_string_expr(&expr_str) {
                        expr_str = string_utilities::coerce_expr_to_owned_string(&expr_str);
                    }
                }

                // Auto-convert borrowed string parameters to owned String for struct fields.
                // Windjammer `string` params are already Rust `String` — only coerce `&str`/reference params.
                if let Expression::Identifier { name: id, .. } = expr {
                    let is_borrowed_string_param = self.current_function_params.iter().any(|p| {
                        if p.name != *id {
                            return false;
                        }
                        match &p.type_ {
                            Type::Reference(inner) => matches!(**inner, Type::String)
                                || matches!(**inner, Type::Custom(ref name) if name == "str" || name == "string"),
                            _ => false,
                        }
                    });

                    if is_borrowed_string_param
                        && !string_utilities::already_owned_string_expr(&expr_str)
                    {
                        let struct_name = self.current_struct_literal_name.as_deref().unwrap_or("");
                        if let Some(field_types) = self.lookup_struct_field_types(struct_name) {
                            if let Some(field_type) = field_types.get(field_name) {
                                let field_is_string = matches!(field_type, Type::String)
                                    || matches!(field_type, Type::Custom(ref n) if n == "string" || n == "String");
                                if field_is_string {
                                    expr_str = string_utilities::coerce_expr_to_owned_string(&expr_str);
                                }
                            }
                        }
                    }

                    // Phase 2 &str param stored into owned String field → .to_string() at site.
                    if self.str_ref_optimized_params.contains(id) {
                        let struct_name = self.current_struct_literal_name.as_deref().unwrap_or("");
                        if let Some(field_types) = self.lookup_struct_field_types(struct_name) {
                            if let Some(field_type) = field_types.get(field_name) {
                                let field_is_string = matches!(field_type, Type::String)
                                    || matches!(field_type, Type::Custom(ref n) if n == "string" || n == "String");
                                if field_is_string && !expr_str.ends_with(".to_string()") {
                                    expr_str = format!("{}.to_string()", expr_str);
                                }
                            }
                        }
                    }
                }

                expr_str = self.coerce_if_arm_text_tails(expr, field_name, expr_str);

                // `pub const FOO: string` lowers to &'static str; owned String fields need .to_string().
                if let Expression::Identifier { name: id, .. } = expr {
                    if string_utilities::is_string_const_identifier(
                        id,
                        self.auto_clone_analysis.as_ref(),
                        Some(&self.module_string_consts),
                    ) && !expr_str.ends_with(".to_string()")
                    {
                        let struct_name = self.current_struct_literal_name.as_deref().unwrap_or("");
                        let field_is_string = self
                            .lookup_struct_field_types(struct_name)
                            .and_then(|fields| fields.get(field_name))
                            .is_some_and(|field_type| {
                                matches!(field_type, Type::String)
                                    || matches!(field_type, Type::Custom(ref n) if n == "string" || n == "String")
                            })
                            || !struct_name.is_empty();
                        if field_is_string {
                            expr_str = format!("{}.to_string()", expr_str);
                        }
                    }
                }

                // Borrowed formals need `.clone()` when assigned to owned struct fields.
                if let Expression::Identifier { name: id, .. } = expr {
                    if self.inferred_borrowed_params.contains(id)
                        || self.emitted_rust_ref_formals.contains(id)
                    {
                        let struct_name = self.current_struct_literal_name.as_deref().unwrap_or("");
                        if let Some(field_types) = self.lookup_struct_field_types(struct_name) {
                            if let Some(field_type) = field_types.get(field_name) {
                                let field_is_string = matches!(field_type, Type::String)
                                    || matches!(field_type, Type::Custom(ref n) if n == "string" || n == "String");
                                if field_is_string && !expr_str.ends_with(".clone()")
                                    && !expr_str.ends_with(".to_string()") {
                                        expr_str = format!("{}.clone()", expr_str);
                                    }
                                let field_is_vec = matches!(field_type, Type::Vec(_))
                                    || matches!(
                                        field_type,
                                        Type::Parameterized(name, _) if name == "Vec"
                                    );
                                if field_is_vec && !expr_str.ends_with(".clone()") {
                                    expr_str = format!("{}.clone()", expr_str);
                                }
                            }
                        }
                    }
                }

                // Iterator binding `for label in &self.tracked_labels` → `&String` into `String` field
                if let Expression::Identifier { name: id, .. } = expr {
                    if self.borrowed_iterator_vars.contains(id) {
                        let struct_name = self.current_struct_literal_name.as_deref().unwrap_or("");
                        if let Some(field_types) = self.lookup_struct_field_types(struct_name) {
                            if let Some(field_type) = field_types.get(field_name) {
                                let field_is_string = matches!(field_type, Type::String)
                                    || matches!(field_type, Type::Custom(ref n) if n == "string" || n == "String");
                                if field_is_string && !expr_str.ends_with(".clone()") {
                                    if expr_str.ends_with(".to_string()") {
                                        // Already coerced from &str → String
                                    } else {
                                        expr_str = format!("{}.clone()", expr_str);
                                    }
                                }
                            }
                        }
                    }
                }

                // For-loop iterator `for x in &vec`: field access in struct literal needs clone.
                if let Expression::FieldAccess { object, .. } = expr {
                    if let Expression::Identifier { name: obj_name, .. } = &**object {
                        if self.borrowed_iterator_vars.contains(obj_name)
                            && !expr_str.ends_with(".clone()")
                        {
                            let is_copy = self
                                .infer_expression_type(expr)
                                .as_ref()
                                .is_some_and(|t| self.is_type_copy(t));
                            if !is_copy {
                                expr_str = format!("{}.clone()", expr_str);
                            }
                        }
                    }
                }

                // CRITICAL: Auto-clone self.field when constructing struct from borrowed self
                // Pattern: fn method(&self) -> Self { Self { field: self.field } }
                // Non-Copy fields from borrowed self need to be cloned
                if let Expression::FieldAccess { object, .. } = expr {
                    if let Expression::Identifier { name: obj_name, .. } = &**object {
                        if obj_name == "self" && !expr_str.contains(".clone()") {
                            // Check if current function takes &self (borrowed)
                            let self_is_borrowed =
                                self.current_function_params.iter().any(|p| {
                                    p.name == "self"
                                        && matches!(
                                            p.ownership,
                                            crate::parser::OwnershipHint::Ref
                                        )
                                });

                            if self_is_borrowed {
                                // Clone the field access since self is borrowed
                                expr_str = format!("{}.clone()", expr_str);
                            }
                        }
                    }
                }

                // E0308: bindings from match/if-let on `&T` are `&U` when `U: Copy`
                if matches!(
                    expr,
                    Expression::Identifier { .. } | Expression::FieldAccess { .. }
                ) {
                    expr_str = self.peel_copy_ref_binding_for_struct_field(expr, &expr_str);
                    expr_str =
                        self.clone_non_copy_ref_binding_for_struct_field(expr, &expr_str);
                }

                // `None` / bool keywords are not bindings — auto_clone path
                // can false-hit `"None"` at the wrong statement_idx → `None.clone()`.
                // Unit Option::None is Copy when the field payload is Copy.
                if let Expression::Identifier { name: id, .. } = expr {
                    let is_unit_keyword = id == "None" || id == "true" || id == "false";
                    // Copy struct fields auto-copy — strip / skip `.clone()` even
                    // when if/else float locals were not yet in `local_var_types`.
                    let field_is_copy = self
                        .lookup_struct_field_types(name)
                        .and_then(|ft| ft.get(field_name))
                        .is_some_and(|t| self.is_type_copy(t));
                    if field_is_copy && expr_str.ends_with(".clone()") {
                        expr_str = expr_str
                            .strip_suffix(".clone()")
                            .unwrap_or(&expr_str)
                            .to_string();
                    }
                    if !is_unit_keyword {
                        if let Some(ref analysis) = self.auto_clone_analysis {
                            let needs_reuse_clone = analysis
                                .needs_clone(id, self.current_statement_idx)
                                .is_some()
                                || analysis.needs_clone_anywhere(id);
                            if needs_reuse_clone
                                && !expr_str.ends_with(".clone()")
                                && !expr_str.ends_with(".to_string()")
                                && !field_is_copy && !self.ident_skips_auto_clone_as_copy(id, expr)
                                {
                                    expr_str = format!("{}.clone()", expr_str);
                                }
                        }
                    }
                }

                // `impl Into<String>` formals must `.into()` when stored into owned
                // `String` fields (`BenchRow { algorithm: name }` — not only shorthand).
                if let Expression::Identifier { name: id, .. } = expr {
                    if self.into_string_formal_params.contains(id)
                        && !expr_str.ends_with(".into()")
                        && !expr_str.ends_with(".to_string()")
                    {
                        let struct_name = self.current_struct_literal_name.as_deref().unwrap_or("");
                        let field_is_string = self
                            .lookup_struct_field_types(struct_name)
                            .and_then(|ft| ft.get(field_name))
                            .is_some_and(|t| {
                                matches!(t, Type::String)
                                    || matches!(
                                        t,
                                        Type::Custom(ref n) if n == "string" || n == "String"
                                    )
                            });
                        if field_is_string {
                            expr_str = format!("{}.into()", expr_str);
                        }
                    }
                }

                expr_str = self.box_recursive_layout_field(name, field_name, expr, expr_str);

                // Check for field shorthand: if expr is just the field name AND no conversion applied, use shorthand
                // Only use shorthand if the generated expression exactly matches the field name
                // (no .to_string(), .clone(), etc. conversions)
                if let Expression::Identifier { name: id, .. } = expr {
                    if id == field_name && expr_str == *field_name {
                        if self.into_string_formal_params.contains(id) {
                            let used_multiple_times = identifier_usage_counts
                                .get(id)
                                .is_some_and(|count| *count > 1);
                            if used_multiple_times {
                                return format!("{}: {}.clone().into()", field_name, field_name);
                            }
                            return format!("{}: {}.into()", field_name, field_name);
                        }
                        let used_multiple_times = identifier_usage_counts
                            .get(id)
                            .is_some_and(|count| *count > 1);
                        if used_multiple_times {
                            // Copy locals (if/else float) and Copy fields must
                            // not re-clone — formals-only was too narrow.
                            let field_is_copy = self
                                .lookup_struct_field_types(name)
                                .and_then(|ft| ft.get(field_name))
                                .is_some_and(|t| self.is_type_copy(t));
                            if !field_is_copy && !self.ident_skips_auto_clone_as_copy(id, expr) {
                                return format!("{}: {}.clone()", field_name, field_name);
                            }
                        }
                        // Shorthand: User { name } instead of User { name: name }
                        // Only safe when no type conversion was needed
                        return field_name.clone();
                    }
                }

                format!("{}: {}", field_name, expr_str)
            })
            .collect();

        // Restore struct literal context
        self.current_struct_literal_name = prev_struct_name;

        let qualified_name =
            self.qualify_stdlib_type_identifier(&self.qualify_external_path_identifier(name));
        format!("{} {{ {} }}", qualified_name, field_str.join(", "))
    }

    /// Generate code for index expression array[index]
    /// Handles auto-cast to usize, slice syntax, auto-borrow/clone for non-Copy elements
    fn peel_reference_type(t: &Type) -> &Type {
        match t {
            Type::Reference(inner) | Type::MutableReference(inner) => Self::peel_reference_type(inner),
            other => other,
        }
    }

    pub(in crate::codegen::rust) fn generate_index(
        &mut self,
        object: &Expression<'ast>,
        index: &Expression<'ast>,
        expr_to_generate: &Expression<'ast>,
    ) -> String {
        // INDEX CHAIN OPTIMIZATION: When generating the object of an Index expression,
        // suppress auto-clone. In `a[i][j]`, Rust auto-derefs `a[i]` (returns &Vec<T>)
        // to access [j]. Cloning the intermediate Vec is wasteful and wrong.
        // Same logic as in_field_access_object for FieldAccess chains.
        let prev_field_access = self.in_field_access_object;
        self.in_field_access_object = true;
        let obj_str = self.generate_expression(object);
        self.in_field_access_object = prev_field_access;

        // Special case: if index is a Range, this is slice syntax
        // FIXED: Don't add & - Rust will auto-coerce to &[T] when needed
        // This prevents "&temporary" errors when chaining methods like .to_vec()
        if let Expression::Range {
            start,
            end,
            inclusive,
            ..
        } = index
        {
            let prev_index_ctx = self.in_index_context;
            let prev_index_assign_int = self.assignment_int_target_type.clone();
            let prev_value_targets = self.take_value_targets_for_index_position();
            self.in_index_context = true;
            // Slice bounds are usize, same as `a[i + 1]`. An ambient i32 slot must
            // not suffix the end literal (`section[i..i + 1_i32]`).
            let bound_is_offset = |expr: &Expression<'ast>| {
                matches!(
                    expr,
                    Expression::Binary {
                        op: crate::parser::BinaryOp::Add | crate::parser::BinaryOp::Sub,
                        ..
                    }
                )
            };
            let _ = bound_is_offset;
            // Slice bounds are always `usize` (`s[6..]` must not default the literal to i32).
            self.assignment_int_target_type = Some(Type::Custom("usize".into()));
            let mut start_str = self.generate_expression(start);
            let mut end_str = self.generate_expression(end);
            self.in_index_context = prev_index_ctx;
            self.assignment_int_target_type = prev_index_assign_int;
            self.restore_value_targets(prev_value_targets);
            self.maybe_cast_index_to_usize(&mut start_str, start);
            self.maybe_cast_index_to_usize(&mut end_str, end);
            let range_op = if *inclusive { "..=" } else { ".." };
            let range_expr = format!("{}[{}{}{}]", obj_str, start_str, range_op, end_str);
            let obj_is_text = self
                .infer_expression_type(object)
                .as_ref()
                .is_some_and(crate::codegen::rust::types::is_windjammer_text_type);
            if (self.in_owned_value_context || self.in_struct_literal_field) && obj_is_text {
                return format!("{}.to_string()", range_expr);
            }
            return range_expr;
        }

        let prev_index_ctx = self.in_index_context;
        let prev_index_assign_int = self.assignment_int_target_type.clone();
        let prev_value_targets = self.take_value_targets_for_index_position();
        self.in_index_context = true;
        if matches!(
            index,
            Expression::Binary {
                op: crate::parser::BinaryOp::Add | crate::parser::BinaryOp::Sub,
                ..
            }
        ) {
            self.assignment_int_target_type = Some(Type::Custom("usize".into()));
        }
        self.in_index_context = true;
        // A scalar index of an assignment target is read, not written.
        let target = self.generating_assignment_target;
        if self.infer_expression_type(index).is_some_and(|t| self.is_type_copy(&t)) {
            self.generating_assignment_target = false;
        }
        let index_text = self.generate_expression(index);
        self.generating_assignment_target = target;
        let mut idx_str = crate::codegen::rust::solver_widths::bare_index_conversion(index_text);
        self.in_index_context = prev_index_ctx;
        self.assignment_int_target_type = prev_index_assign_int;
        self.restore_value_targets(prev_value_targets);

        // Match/if-let on `.as_ref()` binds `&usize` etc.; array indexing needs owned index.
        if let Some(ty) = self.infer_expression_type(index) {
            let pointee = match &ty {
                Type::Reference(inner) | Type::MutableReference(inner) => Some(inner.as_ref()),
                _ => None,
            };
            // A leading `*` already reads the value (the solver's `*a as usize` conversion).
            if pointee.is_some_and(|t| self.is_type_copy(t)) && !idx_str.starts_with('*') {
                idx_str = format!("*({idx_str})");
            }
        }

        // `map[key]` looks the key up by reference: no `usize` cast, and `Index` takes `&Q`.
        let object_ty = self.infer_expression_type(object);
        let map_value_ty = match object_ty.as_ref().map(Self::peel_reference_type) {
            Some(Type::Parameterized(name, args))
                if crate::type_classification::is_map_type_name(name) && args.len() == 2 =>
            {
                Some(args[1].clone())
            }
            _ => None,
        };
        if let Some(value_ty) = map_value_ty {
            let key_ty = self.infer_expression_type(index);
            let key_expr = if idx_str.starts_with('"') || idx_str.starts_with('&') {
                idx_str
            } else {
                match key_ty.as_ref() {
                    Some(t) if crate::codegen::rust::types::is_windjammer_text_type(t) => {
                        format!("&*{idx_str}")
                    }
                    Some(Type::Reference(_)) if !idx_str.starts_with("*(") => idx_str,
                    _ => format!("&{idx_str}"),
                }
            };
            let lookup = format!("{}[{}]", obj_str, key_expr);
            let plain = self.generating_assignment_target
                || self.in_borrow_context
                || self.in_field_access_object
                || self.suppress_borrowed_clone
                || self.is_type_copy(&value_ty);
            return if plain { lookup } else { format!("{lookup}.clone()") };
        }

        self.maybe_cast_index_to_usize(&mut idx_str, index);
        if let Expression::Identifier { name, .. } = index {
            if self.codegen_i32_binding_names.contains(name)
                && !idx_str.contains(" as usize")
                && !idx_str.ends_with("_usize")
            {
                idx_str = format!("{} as usize", idx_str);
            }
        }
        let final_idx = idx_str;

        // WJ `string[i]` / `String[i]` / `&str[i]` → Rust byte indexing.
        // `str` does not implement `Index<usize>`; Cap UTF-8 body→`Vec<u8>` needs
        // `as_bytes()[i]`. Driven by text-type predicate — not method-name heuristics.
        if self
            .infer_expression_type(object)
            .as_ref()
            .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
        {
            return format!("{}.as_bytes()[{}]", obj_str, final_idx);
        }

        let base_expr = format!("{}[{}]", obj_str, final_idx);

        // CLONE-BORROWED-TO-OWNED: an owned element read is decided by the IR fact alone.
        if !self.generating_assignment_target {
            if let Some(clone) = self.element_read_clone(expr_to_generate) {
                return if clone { format!("{base_expr}.clone()") } else { base_expr };
            }
        }

        // Owned call-site formals: clone non-Copy / Custom index elements (E0507). Empty WJ
        // std stubs (`Row {}`) may be misclassified Copy while runtime types are Clone-only.
        // skip when this Index is only an intermediate object for FieldAccess
        // (`chunks[i].coord`) — parent owns the ownership decision for the field.
        if self.in_call_argument_generation
            && !self.generating_assignment_target
            && !self.in_field_access_object
        {
            let et = self
                .infer_expression_type(object)
                .as_ref()
                .and_then(|t| Self::peeled_collection_element_type(t))
                .cloned();
            // Copy elements (incl. `u64` / unit enums as Custom) pass by value.
            // Do not force-clone all Custom — that heuristic cloned `Vec<u64>` indexes.
            let needs_clone = match et.as_ref() {
                None => true,
                Some(t) => !self.is_type_copy(t),
            };
            if needs_clone {
                return format!("{}.clone()", base_expr);
            }
        }

        // WINDJAMMER PHILOSOPHY: Auto-borrow Vec indexing for non-Copy types (E0507 fix).
        // Rust doesn't allow moving out of a Vec index (E0507).
        // For Copy types: vec[idx] works directly (value is copied).
        // For non-Copy types: &vec[idx] (borrow) or vec[idx].clone() when owned needed.
        //
        // PREFER BORROW over clone: &vec[idx] is zero-cost; .clone() allocates.
        //
        // CRITICAL: NEVER add & or .clone() in these contexts:
        // 1. Assignment target: vec[i] = value (can't assign to .clone() or &)
        // 2. Borrow context: &vec[i] (parent adds &, we output vec[idx] only)
        // 3. Field access: vec[i].field (Rust allows field access through ref)
        // 4. Comparison context: vec[i] == val (comparisons work on &T)
        let suppress_borrow_or_clone = self.generating_assignment_target
            || self.in_borrow_context
            || self.in_field_access_object
            || self.suppress_borrowed_clone;

        // TDD: Struct literal fields need owned values - force .clone() for Vec<String> etc.
        // Peel &Vec<T> (generated Rust for WJ `Vec<T>` params) so Copy element detection works.
        // never force-clone an intermediate Index when a parent FieldAccess is
        // reading a field (`chunks[i].coord`). `in_field_access_object` already marks
        // chain intermediates — owned call-arg context must not undo that (else
        // `chunks[i].clone().coord` for Copy fields).
        let element_type = self
            .infer_expression_type(object)
            .as_ref()
            .and_then(|t| Self::peeled_collection_element_type(t))
            .cloned();
        let force_clone_for_owned_context = (self.in_struct_literal_field
            || self.in_owned_value_context)
            && !self.in_field_access_object
            && element_type
                .as_ref()
                .map(|et| !self.is_type_copy(et))
                .unwrap_or(true)
            && !self.in_borrow_context
            && !self.generating_assignment_target;

        let suppress_borrow_or_clone = suppress_borrow_or_clone && !force_clone_for_owned_context;

        if !suppress_borrow_or_clone {
            // First check auto_clone_analysis (path-based analysis)
            if let Some(path) = ast_utilities::extract_field_access_path(expr_to_generate) {
                if let Some(ref analysis) = self.auto_clone_analysis {
                    if analysis
                        .needs_clone(&path, self.current_statement_idx)
                        .is_some()
                    {
                        let is_copy = self
                            .infer_expression_type(expr_to_generate)
                            .as_ref()
                            .is_some_and(|t| self.is_type_copy(t));
                        if !is_copy {
                            // Path analysis says clone needed (e.g. passed to owned param)
                            return format!("{}.clone()", base_expr);
                        }
                    }
                }
            }

            // Fallback: Type-based handling for Vec<NonCopy>[idx]
            // E0507 fix: vec[idx] for String tries to move → use &vec[idx] (borrow)
            // When owned value needed (struct literal): vec[idx].clone()
            let element_resolution = self
                .infer_expression_type(object)
                .as_ref()
                .and_then(|obj_ty| Self::peeled_collection_element_type(obj_ty))
                .map(|elem_type| (true, !self.is_type_copy(elem_type)));

            match element_resolution {
                Some((_, true)) => {
                    if force_clone_for_owned_context {
                        // E0507: borrow the slot then own (`&vec[i]`), never move out.
                        if element_type
                            .as_ref()
                            .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
                        {
                            return format!("(&{}).to_string()", base_expr);
                        }
                        return format!("(&{}).clone()", base_expr);
                    } else {
                        return format!("&{}", base_expr);
                    }
                }
                Some((_, false)) => {
                    // Copy type — bare indexing is fine
                }
                None => {
                    // Unknown element type: use .clone() as a safe default.
                    // .clone() works for both Copy (trivial copy) and non-Copy
                    // (deep clone). Avoids E0507 without changing the expression
                    // type the way & would.
                    return format!("{}.clone()", base_expr);
                }
            }
        }

        // `Vec<T>` / slice indexing in Rust already yields `T` for `T: Copy` in value
        // contexts (via the `Index` trait's desugaring). Emitting `*(vec[i])` was an
        // attempted E0308 workaround but is invalid: for `Copy` elements the inner
        // expression is already `T`, so `*` triggers E0614 for both owned and `&Vec<T>`
        // receivers.

        base_expr
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// Recursive layout fields emit as `Box<T>`: wrap the literal value (a value already typed `Box<..>` stays).
    fn box_recursive_layout_field(&self, struct_name: &str, field_name: &str, expr: &Expression<'ast>, expr_str: String) -> String {
        let Some(field_ty) = self.lookup_struct_field_types(struct_name).and_then(|ft| ft.get(field_name).cloned()) else { return expr_str };
        let already_boxed = self.infer_expression_type(expr).is_some_and(|t| crate::codegen::rust::recursive_struct_layout::type_is_box(&t));
        if crate::codegen::rust::recursive_struct_layout::type_is_box(&field_ty) && !expr_str.starts_with("Box::new(") && !already_boxed {
            format!("Box::new({})", expr_str)
        } else {
            expr_str
        }
    }

    /// An index (or slice bound) is a position, never the element's value: the value targets of the
    /// enclosing expression (`data.push(av[k])` expects an `f64` element) must not type the
    /// position's operands (`av[(i * cols + j) as usize]` keeps `i`, `cols`, `j` as `i64`).
    fn take_value_targets_for_index_position(&mut self) -> (Option<Type>, Option<Type>) {
        (self.assignment_float_target_type.take(), self.call_arg_expected_type.take())
    }

    fn restore_value_targets(&mut self, saved: (Option<Type>, Option<Type>)) {
        self.assignment_float_target_type = saved.0;
        self.call_arg_expected_type = saved.1;
    }
}
