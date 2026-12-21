//! Operator and type conversion expression generation
//!
//! Handles generation of:
//! - Type casts (expr as Type)
//! - Unary operators (!expr, -expr, *expr, &expr, &mut expr)

use crate::parser::{Expression, Literal, OwnershipHint, Type, UnaryOp};

use super::{operators, CodeGenerator};

impl<'ast> CodeGenerator<'ast> {
    /// Generate code for cast expression (expr as Type)
    /// E0606 FIX: Cannot cast &T as U - auto-deref borrowed parameters first
    pub(in crate::codegen::rust) fn generate_cast(
        &mut self,
        expr: &Expression<'ast>,
        type_: &Type,
    ) -> String {
        // collapse `(e as i32|i64) as usize` → `e as usize`.
        // Terrain / frame_analysis wrote mid-width truncations; a single `as usize`
        // is enough for non-negative index coords (and drops redundant mid casts).
        if Self::cast_target_is_usize(type_) {
            if let Expression::Cast {
                expr: inner,
                type_: mid,
                ..
            } = expr
            {
                if Self::cast_target_is_i32(mid) || Self::cast_target_is_i64(mid) {
                    return self.generate_cast(inner, type_);
                }
            }
        }

        // P3.250: outer call-arg / assignment int targets (e.g. `Vec<u8>::push`) must not
        // suffix nested bitop/shift literals as `_u8`. The cast result carries the target
        // width; the operand is typed from its own peers (i64 & 0xff → 255_i64).
        // also clear struct-field width so `field: (total / 3) as u64` does not
        // force `3_u64` inside the division.
        let prev_call_arg = self.call_arg_expected_type.take();
        let prev_assign_int = self.assignment_int_target_type.take();
        let prev_in_struct_field = self.in_struct_literal_field;
        self.in_struct_literal_field = false;
        // The cast applies to the WHOLE operand: an index-position `usize` expectation belongs to the
        // cast's result, never to the operand's peers (`items[((i + 1) % n) as usize]` keeps `i` an
        // `i64`; pushing `as usize` onto `i` mixes widths against `n`).
        // A bare literal operand has no peers: in an index position it stays unsuffixed (`mask[0 as usize]`, not
        // `mask[0_i64 as usize]`).
        let operand_is_bare_int_literal = matches!(expr, Expression::Literal { value: Literal::Int(_), .. });
        let prev_in_index = self.in_index_context;
        if !operand_is_bare_int_literal {
            self.in_index_context = false;
        }

        // Add parentheses around binary expressions for correct precedence
        // because `as` has higher precedence than arithmetic in Rust:
        // `a + b as usize` is parsed as `a + (b as usize)`, not `(a + b) as usize`
        let mut expr_str = match expr {
            // `-1 as u8`: Rust would type the literal from the cast target (E0600 on unsigned);
            // Windjammer's unsuffixed literal is `int` (i64), so the operand is `(-1_i64)`.
            Expression::Unary {
                op: UnaryOp::Neg,
                operand:
                    Expression::Literal {
                        value: Literal::Int(n),
                        ..
                    },
                ..
            } => format!("(-{}_i64)", n),
            Expression::Binary { .. } => {
                format!("({})", self.generate_expression(expr))
            }
            _ => self.generate_expression(expr),
        };

        self.call_arg_expected_type = prev_call_arg;
        self.assignment_int_target_type = prev_assign_int;
        self.in_struct_literal_field = prev_in_struct_field;
        self.in_index_context = prev_in_index;
        // Copy cast targets must not keep a stale shared borrow on the operand
        // (`&idx as usize` → E0606). Strip leading `&` before composing the cast.
        // also strip operand `.clone()` — Copy cast results never need it
        // (`children_copy[c].clone() as u64` → `children_copy[c] as u64`).
        if self.is_type_copy(type_) {
            if let Some(rest) = expr_str.strip_prefix('&') {
                if !rest.starts_with("mut ") {
                    expr_str = rest.to_string();
                }
            }
            crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut expr_str);
        }
        // E0606 FIX: Cannot cast &T as U (e.g. &i32 as usize).
        // When the cast source is a borrowed parameter or a borrowed match arm
        // binding, auto-deref first.
        if let Expression::Identifier { name, .. } = expr {
            let is_borrowed = self.inferred_borrowed_params.contains(name)
                || self.borrowed_iterator_vars.contains(&name.to_string())
                || self.current_function_params.iter().any(|p| {
                    p.name == *name
                        && matches!(p.ownership, OwnershipHint::Ref | OwnershipHint::Mut)
                });
            if is_borrowed && !expr_str.starts_with('*') {
                expr_str = format!("*{}", expr_str);
            }
        }
        if !expr_str.starts_with('*') {
            if let Some(Type::Reference(inner) | Type::MutableReference(inner)) =
                self.infer_expression_type(expr)
            {
                if self.is_type_copy(inner.as_ref()) {
                    let root_is_borrowed = matches!(expr, Expression::Identifier { name, .. }
                        if self.inferred_borrowed_params.contains(name)
                            || self.borrowed_iterator_vars.contains(name));
                    if root_is_borrowed {
                        expr_str = format!("*{}", expr_str);
                    }
                }
            }
        }
        let type_str = self.type_to_rust(type_);
        let cast = format!("{} as {}", expr_str, type_str);
        crate::codegen::rust::expression_utilities::sanitize_cast_trailing_clone(&cast)
    }

    /// Generate code for unary expression (!expr, -expr, *expr, &expr, &mut expr)
    /// `operand` of an `edit` argument is itself a `&mut` binding (an `edit` parameter passed on, or a local
    /// already lent mutably): the call reborrows it, so the argument is the bare binding.
    pub(in crate::codegen::rust) fn edit_passes_on_mut_binding(
        &self,
        operand: &Expression<'ast>,
    ) -> bool {
        let Expression::Identifier { name, .. } = operand else {
            return false;
        };
        let edit_param = self
            .current_function_params
            .iter()
            .any(|p| p.name == *name && crate::parser::edit_marker::is_edit_parameter(p));
        name != "self"
            && (edit_param
                || self.closure_edit_params.contains(name.as_str())
                || self.identifier_already_mut_ref(name))
    }

    /// The operand of `edit x` when `x` is passed on as is (`edit_passes_on_mut_binding`).
    pub(in crate::codegen::rust) fn edit_passed_on_operand(
        &self,
        arg: &'ast Expression<'ast>,
    ) -> Option<&'ast Expression<'ast>> {
        match arg {
            Expression::Unary {
                op: crate::parser::UnaryOp::MutRef,
                operand,
                ..
            } if self.edit_passes_on_mut_binding(operand) => Some(*operand),
            _ => None,
        }
    }

    /// The Rust text of `edit x` when `x` is a binding already `&mut` (`edit_passed_on_operand`): the binding itself.
    pub(in crate::codegen::rust) fn edit_passed_on_name(
        &self,
        arg: &'ast Expression<'ast>,
    ) -> Option<String> {
        match self.edit_passed_on_operand(arg)? {
            Expression::Identifier { name, .. }
                if crate::codegen::rust::stdlib_method_traits::rust_ident_is_keyword(name) =>
            {
                Some(format!("r#{name}"))
            }
            Expression::Identifier { name, .. } => Some(name.to_string()),
            _ => None,
        }
    }

    pub(in crate::codegen::rust) fn generate_unary(
        &mut self,
        op: &crate::parser::UnaryOp,
        operand: &Expression<'ast>,
    ) -> String {
        use crate::parser::Literal;
        if matches!(op, crate::parser::UnaryOp::Neg) {
            if let Expression::Literal {
                value: lit @ Literal::Int(_),
                ..
            } = operand
            {
                let s = self.generate_literal_with_context(lit, operand);
                return format!("-{}", s);
            }
        }

        // TDD FIX: Explicit deref handling is now in balance_eq_operands_for_rust
        // where we have access to BOTH operands to make the right decision

        // Strip `*` for owned Copy types that don't implement Deref.
        // User writes `*id` but `id` is already owned (e.g., from for-loop over owned Vec) —
        // dereffing a non-Deref type is E0614.
        // BUT keep `*` when the variable is actually a reference (local ref, borrowed param,
        // borrowed iterator var) — deref is valid and necessary there.
        if matches!(op, crate::parser::UnaryOp::Deref) {
            if let Expression::Identifier { name, .. } = operand {
                // an `edit` parameter is a `&mut` binding: `*c` reads and writes through it, once (a value read of
                // the bare binding would add its own `*`)
                if self.edit_passes_on_mut_binding(operand) {
                    return if crate::codegen::rust::stdlib_method_traits::rust_ident_is_keyword(
                        name,
                    ) {
                        format!("*r#{name}")
                    } else {
                        format!("*{name}")
                    };
                }
                let is_borrowed = self.inferred_borrowed_params.contains(name.as_str())
                    || self.borrowed_iterator_vars.contains(name);
                let is_local_ref = self.local_var_types.get(name.as_str()).is_some_and(|t| {
                    matches!(
                        t,
                        crate::parser::Type::Reference(_)
                            | crate::parser::Type::MutableReference(_)
                    )
                });
                if !is_borrowed && !is_local_ref {
                    let is_copy = self
                        .infer_expression_type(operand)
                        .as_ref()
                        .is_some_and(|t| self.is_type_copy(t));
                    if is_copy {
                        return self.generate_expression(operand);
                    }
                }
            }
        }

        // Strip explicit & when operand is already a reference type
        // (e.g., user writes `&key` but key: str → &str, so &key = &&str)
        if matches!(op, crate::parser::UnaryOp::Ref) {
            if let Expression::Identifier { name, .. } = operand {
                if self.identifier_already_ref(name) {
                    return self.generate_expression(operand);
                }
            }
        }

        // `edit x` where `x` is already a `&mut` binding (an `edit` parameter passed on): Rust reborrows `x` at the
        // call, so `&mut x` would be `&mut &mut T` and need `mut x`.
        if matches!(op, crate::parser::UnaryOp::MutRef) && self.edit_passes_on_mut_binding(operand)
        {
            // the binding itself: a value read would add `*` or a clone
            if let Expression::Identifier { name, .. } = operand {
                return if crate::codegen::rust::stdlib_method_traits::rust_ident_is_keyword(name) {
                    format!("r#{name}")
                } else {
                    name.to_string()
                };
            }
            return self.generate_expression(operand);
        }

        // `&v[a..b]`: the desugared slice already generates `&v[a..b]`.
        if matches!(op, crate::parser::UnaryOp::Ref)
            && self.expr_is_slice_sugar(operand)
        {
            return self.generate_expression(operand);
        }

        let op_str = operators::unary_op_to_rust(op);

        // BORROW CONTEXT: When generating &expr or &mut expr, suppress Vec index
        // auto-clone in the operand. We want a reference to the original element.
        // e.g., &self.items[i] → NOT &self.items[i].clone()
        //        &mut self.items[i] → NOT &mut self.items[i].clone()
        let is_borrow = matches!(
            op,
            crate::parser::UnaryOp::Ref | crate::parser::UnaryOp::MutRef
        );
        let is_deref = matches!(op, crate::parser::UnaryOp::Deref);
        let prev_borrow = self.in_borrow_context;
        if is_borrow {
            self.in_borrow_context = true;
        }
        // When generating *expr, suppress in_owned_value_context for the
        // inner operand to prevent double-deref (**x). The explicit * already
        // handles the deref; the owned-value-context * would be redundant.
        let prev_owned = self.in_owned_value_context;
        if is_deref {
            self.in_owned_value_context = false;
        }
        let operand_str = self.generate_expression(operand);
        self.in_borrow_context = prev_borrow;
        self.in_owned_value_context = prev_owned;

        // CRITICAL: Preserve parentheses for binary expressions in unary context
        // !(a || b) should generate !(a || b), not !a || b
        // Binary operators have lower precedence than unary operators, so we need parens
        // A cast operand too: `-(x as i64)` must not become `-x as i64` (`as` binds looser).
        let needs_parens = matches!(operand, Expression::Binary { .. } | Expression::Cast { .. });

        if needs_parens {
            format!("{}({})", op_str, operand_str)
        } else {
            format!("{}{}", op_str, operand_str)
        }
    }

    fn cast_target_is_usize(type_: &Type) -> bool {
        matches!(type_, Type::Custom(n) if n == "usize")
    }

    fn cast_target_is_i32(type_: &Type) -> bool {
        crate::ir::node::parser_type_to_base_type(type_) == crate::ir::safety_type::BaseType::I32
    }

    fn cast_target_is_i64(type_: &Type) -> bool {
        matches!(type_, Type::Int) || matches!(type_, Type::Custom(n) if n == "i64" || n == "int")
    }
}
