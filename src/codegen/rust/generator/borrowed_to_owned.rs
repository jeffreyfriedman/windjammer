//! Owned values made from borrowed ones: returns, struct fields and indexed elements.

use super::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Deref `&Copy` / `&mut Copy` expressions when the function returns an owned Copy type.
    /// Handles `.get().unwrap()` chains and other reference-producing expressions.
    pub(crate) fn coerce_return_ref_to_owned_copy(
        &self,
        expr_str: &mut String,
        expr: &crate::parser::Expression,
    ) {
        if expr_str.starts_with('*')
            || expr_str.ends_with(".clone()")
            || Self::receiver_already_owned(expr_str)
        {
            return;
        }
        let expects_owned = !matches!(
            &self.current_function_return_type,
            Some(Type::Reference(_)) | Some(Type::MutableReference(_))
        );
        if !expects_owned {
            return;
        }
        if let Expression::Identifier { name, .. } = expr {
            if (self.inferred_mut_borrowed_params.contains(name)
                || self.inferred_borrowed_params.contains(name))
                && self
                    .current_function_return_type
                    .as_ref()
                    .is_some_and(|t| self.is_type_copy(t))
                && !expr_str.starts_with('*')
                && !self.str_ref_optimized_params.contains(name)
            // `&str` is the text itself
            {
                *expr_str = format!("*{}", expr_str);
                return;
            }
        }
        if let Some(Type::Reference(inner) | Type::MutableReference(inner)) =
            self.infer_expression_type(expr)
        {
            if self.is_type_copy(inner.as_ref())
                && !matches!(inner.as_ref(), Type::Custom(n) if n == "str")
            {
                *expr_str = format!("*{}", expr_str);
            }
        }
    }

    /// When returning owned `Option<T>` but the expression yields `Option<&T>`
    /// (e.g. `HashMap::get`), append `.copied()` / `.cloned()` from inferred types —
    /// not method-name lists.
    ///
    // never append `.cloned()` onto language-level `Some`/`Ok`/`Err`
    /// (`Some(m.clone()).cloned()` is E0599). Only coerce when Option payload is a ref.
    pub(crate) fn coerce_option_ref_return_to_owned(
        &self,
        expr_str: &mut String,
        expr: &crate::parser::Expression,
    ) {
        if !self.returns_option_owned_type() {
            return;
        }
        if expr_str.ends_with(".cloned()")
            || expr_str.ends_with(".copied()")
            || expr_str.contains(".map(|v| v.clone())")
        {
            return;
        }
        if let crate::parser::Expression::Call { function, .. } = expr {
            if let crate::parser::Expression::Identifier { name, .. } = function {
                if crate::type_classification::is_language_level_payload_call_name(name) {
                    return;
                }
            }
        }
        if !self.expression_type_contains_reference(expr) {
            return;
        }
        let Some(ty) = self.infer_expression_type(expr) else {
            return;
        };
        let Type::Option(inner) = &ty else {
            return;
        };
        match inner.as_ref() {
            Type::MutableReference(_) => {
                *expr_str = format!("{}.map(|v| v.clone())", expr_str);
            }
            Type::Reference(r) if self.is_type_copy(r.as_ref()) => {
                *expr_str = format!("{}.copied()", expr_str);
            }
            Type::Reference(_) => {
                *expr_str = format!("{}.cloned()", expr_str);
            }
            _ => {}
        }
    }

    /// Clone a FieldAccess argument whose root identifier is borrowed when the callee expects Owned.
    ///
    /// Traces through nested field accesses (e.g. `stack.item.id`) to find the root,
    /// then checks if it's borrowed (iterator var, inferred borrow, or explicit `Ref` hint).
    /// Appends `.clone()` for non-Copy types that don't already have it.
    pub(crate) fn maybe_clone_borrowed_field_for_owned_param(
        &self,
        arg: &crate::parser::Expression,
        arg_str: &mut String,
    ) -> bool {
        // `Value::None` is a unit constructor, not a field move.
        if arg_str.ends_with("::None") || arg_str == "None" {
            return false;
        }
        if let crate::parser::Expression::FieldAccess { field, .. } = arg {
            if field == "None" {
                return false;
            }
            let root_name = self.extract_root_identifier(arg);
            if let Some(ref name) = root_name {
                let is_borrowed_iter = self.borrowed_iterator_vars.contains(name);
                let is_explicit_ref = self.current_function_params.iter().any(|p| {
                    p.name == *name && matches!(p.ownership, crate::parser::OwnershipHint::Ref)
                });
                // Include mut-borrowed roots (`&mut self`) — nested
                // `self.config.public_base_url` is not a direct `self.field`.
                let is_inferred_borrowed = self.inferred_borrowed_params.contains(name)
                    || self.inferred_mut_borrowed_params.contains(name)
                    || self.emitted_rust_ref_formals.contains(name);
                let root_behind_ref = self.field_access_root_is_behind_reference(arg);
                // owned/`mut self` can move a non-Copy field into a ctor.
                // Prefer emit truth: only treat `self.field` as behind a ref when self
                // actually emits `&self` / `&mut self` — not owned `mut self` (OwnershipHint::Mut
                // is `&mut`, but inferred mut-borrow flags can also stale-fire).
                let self_emits_owned_receiver = !self.emitted_rust_ref_formals.contains("self")
                    && !self.current_function_params.iter().any(|p| {
                        p.name == "self"
                            && matches!(
                                p.type_,
                                crate::parser::Type::Reference(_)
                                    | crate::parser::Type::MutableReference(_)
                            )
                    });
                let self_field_from_borrowed_receiver = name == "self"
                    && !self_emits_owned_receiver
                    && (self.inferred_borrowed_params.contains("self")
                        || self.inferred_mut_borrowed_params.contains("self")
                        || self.emitted_rust_ref_formals.contains("self")
                        || self.current_method_self_emits_borrowed_receiver()
                        || self.current_function_params.iter().any(|p| {
                            p.name == "self"
                                && matches!(
                                    p.ownership,
                                    crate::parser::OwnershipHint::Ref
                                        | crate::parser::OwnershipHint::Mut
                                )
                        }));

                if (self_field_from_borrowed_receiver
                    || is_borrowed_iter
                    || is_explicit_ref
                    || is_inferred_borrowed
                    || root_behind_ref)
                    && !arg_str.ends_with(".clone()")
                {
                    // Owned callee formals cannot reborrow `&self.field` / `&param.field`
                    // (E0507). Always clone non-Copy fields out of a borrowed root.
                    // Mut-passthrough (`&mut self.field` → `&mut T`) is handled by the
                    // mut-borrow call-site path. A field written back after the call moves out (`writeback_take_arg`).
                    let is_copy = self
                        .infer_expression_type(arg)
                        .as_ref()
                        .is_some_and(|t| self.is_copy_move_out_type(t));
                    if !is_copy {
                        *arg_str = self
                            .writeback_take_arg(arg)
                            .unwrap_or_else(|| format!("{}.clone()", arg_str));
                        return true;
                    }
                }
            }
        }
        false
    }

    /// True when `collection[i]` yields a Copy scalar (e.g. `Vec<u32>[0]` → `u32`).
    pub(crate) fn index_expression_is_copy_scalar(&self, arg: &crate::parser::Expression) -> bool {
        if !matches!(arg, crate::parser::Expression::Index { .. }) {
            return false;
        }
        if let Some(t) = self.infer_expression_type(arg) {
            return self.is_copy_move_out_type(&t);
        }
        if let crate::parser::Expression::Index { object, .. } = arg {
            if let Some(elem) = self
                .infer_expression_type(object)
                .as_ref()
                .and_then(|t| Self::peeled_collection_element_type(t))
                .cloned()
            {
                return self.is_copy_move_out_type(&elem);
            }
        }
        false
    }

    /// Clone a Vec-index expression when the callee expects Owned and the element is non-Copy.
    /// String range slices (`text[lo..hi]`) emit `.to_string()` — Rust indexing yields `str`,
    /// which has no useful `.clone()` into owned `String` (P3.371 theme hex).
    pub(crate) fn maybe_clone_index_for_owned_param(
        &self,
        arg: &crate::parser::Expression,
        arg_str: &mut String,
    ) -> bool {
        if let crate::parser::Expression::Index { object, index, .. } = arg {
            if arg_str.ends_with(".clone()") || arg_str.ends_with(".to_string()") {
                return false;
            }
            let string_range_slice = matches!(index, crate::parser::Expression::Range { .. })
                && self
                    .infer_expression_type(object)
                    .as_ref()
                    .is_some_and(|t| {
                        let bare = match t {
                            crate::parser::Type::Reference(inner)
                            | crate::parser::Type::MutableReference(inner) => inner.as_ref(),
                            other => other,
                        };
                        matches!(bare, crate::parser::Type::String)
                            || matches!(
                                bare,
                                crate::parser::Type::Custom(n) if n == "String" || n == "str"
                            )
                    });
            // Clone when non-Copy, or for Custom elements (empty WJ std stubs may be mis-
            // classified Copy while runtime types are Clone-only — E0507 on `rows[0]`).
            let needs_clone = string_range_slice
                || (!self.index_expression_is_copy_scalar(arg)
                    && match self.infer_expression_type(arg) {
                        None => true,
                        Some(t) => {
                            let bare = match &t {
                                crate::parser::Type::Reference(inner)
                                | crate::parser::Type::MutableReference(inner) => inner.as_ref(),
                                other => other,
                            };
                            !self.is_type_copy(bare)
                                || matches!(bare, crate::parser::Type::Custom(_))
                        }
                    });
            if needs_clone {
                let suffix = if string_range_slice {
                    "to_string()"
                } else {
                    "clone()"
                };
                if arg_str.starts_with('&') {
                    *arg_str = format!("({}).{}", arg_str, suffix);
                } else {
                    *arg_str = format!("{}.{}", arg_str, suffix);
                }
                return true;
            }
        }
        false
    }
}
