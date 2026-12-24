//! Macro and string expression generation
//!
//! Handles generation of:
//! - Macro invocations (println!, format!, vec!, etc.)
//! - String concatenation operations
//! - Format string optimization

use crate::analyzer::OwnershipMode;
use crate::ir::coercion::{compute_coercion, CoercionKind};
use crate::ir::signature_bridge::safety_type_from_parser_type;
use crate::ir::target_encodings::{apply_coercion, Target};
use crate::parser::{Expression, Type};

use super::{string_analysis, CodeGenerator};

impl<'ast> CodeGenerator<'ast> {
    /// P3.368: homogenous int literal suffixes inside `vec![1_u8, 2, 3]`.
    fn vec_macro_int_literal_peer(&self, args: &[&Expression<'ast>]) -> Option<Type> {
        if let Some(elem) = self.vec_macro_expected_element_type() {
            if crate::codegen::rust::type_casting::assignment_int_peer_from_formal(Some(&elem))
                .is_some()
            {
                return crate::codegen::rust::type_casting::assignment_int_peer_from_formal(Some(
                    &elem,
                ));
            }
            if matches!(&elem, Type::Custom(n) if matches!(n.as_str(), "u8" | "i16" | "i8" | "u16" | "u64" | "i64"))
            {
                return Some(elem.clone());
            }
        }
        use crate::parser::Literal;
        for arg in args {
            if let Expression::Literal {
                value: Literal::IntSuffixed(_, suffix),
                ..
            } = arg
            {
                return Some(Type::Custom(suffix.clone()));
            }
        }
        None
    }

    fn generate_vec_macro_arg_strings(&mut self, args: &[&Expression<'ast>]) -> Vec<String> {
        let peer = self.vec_macro_int_literal_peer(args);
        // Elements of an owned `string` slot (`let v: Vec<string> = [match c { .. => "y" }]`) are owned: the literals
        // in an element's branches and arms are too, as in a `let s: string` value.
        let owned_text = self.vec_macro_expected_element_type().is_some_and(|t| crate::ir::formal_predicates::type_is_owned_string(&t));
        args.iter()
            .map(|e| {
                let prev_coerce = std::mem::replace(&mut self.coerce_string_literals_to_owned, owned_text);
                let prev = self.assignment_int_target_type.clone();
                if let Some(t) = peer.clone() {
                    self.assignment_int_target_type = Some(t);
                }
                // Elements are moved into the new collection: they are not themselves call
                // arguments, so identifier emission must apply its own reuse clone.
                let prev_call_arg = std::mem::replace(&mut self.in_call_argument_generation, false);
                let s = self.generate_expression(e);
                self.in_call_argument_generation = prev_call_arg;
                self.assignment_int_target_type = prev;
                self.coerce_string_literals_to_owned = prev_coerce;
                s
            })
            .collect()
    }

    /// `n` of `[x; n]`: a `usize`, generated as an index is (`[0; w * h]` is `vec![0; (w * h) as usize]`).
    fn generate_repeat_count(&mut self, count: &Expression<'ast>) -> String {
        // a written count keeps its suffix: `vec![0; 3_usize]`
        let is_computed = !matches!(count, Expression::Literal { .. });
        let index_context = std::mem::replace(&mut self.in_index_context, is_computed);
        let int_target = self.assignment_int_target_type.replace(Type::Custom("usize".into()));
        let value_targets = self.take_value_targets_for_index_position();
        let mut text = crate::codegen::rust::solver_widths::bare_index_conversion(self.generate_expression(count));
        self.in_index_context = index_context;
        self.assignment_int_target_type = int_target;
        self.restore_value_targets(value_targets);
        self.maybe_cast_index_to_usize(&mut text, count);
        text
    }

    /// Expected element type for `vec![…]` from return type or call-arg context.
    fn vec_macro_expected_element_type(&self) -> Option<Type> {
        // `S { items: vec![..] }`: the field's declared type.
        let field_ty = self
            .in_struct_literal_field
            .then(|| {
                let s = self.current_struct_literal_name.as_ref()?;
                let f = self.current_struct_field_name.as_ref()?;
                self.lookup_struct_field_types(s)?.get(f).cloned()
            })
            .flatten();
        for ctx_ty in [
            field_ty.as_ref(),
            // `let v: Vec<string> = vec![..]`: the annotation is the nearest expectation.
            self.collect_target_type.as_ref(),
            self.current_function_return_type.as_ref(),
            self.call_arg_expected_type.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(elem) = Self::peeled_collection_element_type(ctx_ty) {
                return Some(elem.clone());
            }
        }
        None
    }

    /// Apply IR coercion when a `vec!` element must match an expected collection slot type.
    fn coerce_vec_macro_element(
        &self,
        arg_expr: &Expression<'ast>,
        generated: &str,
        expected_elem: &Type,
    ) -> String {
        if crate::codegen::rust::string_utilities::already_owned_string_expr(generated) {
            return generated.to_string();
        }
        // A module `const …: string` is a `&'static str`: an owned `string` slot takes its copy.
        if crate::codegen::rust::types::is_windjammer_text_type(expected_elem) && self.expression_is_static_str_value(arg_expr) {
            return format!("{generated}.to_string()");
        }
        let actual = self.infer_actual_safety_type(arg_expr, generated);
        let expected = safety_type_from_parser_type(expected_elem, Some(OwnershipMode::Owned));
        let kind = compute_coercion(&actual, &expected);
        if kind == CoercionKind::Identity {
            return generated.to_string();
        }
        apply_coercion(&kind, generated, Target::Rust)
    }

    /// True when `expr` is already Windjammer text (`string` / `String` / `&str`).
    /// Used to skip identity `format!("{}", text)` (P3.671).
    fn expression_is_windjammer_text(&self, expr: &Expression<'ast>) -> bool {
        if let Some(ty) = self.infer_expression_type(expr) {
            if crate::ir::formal_predicates::is_windjammer_text_type(&ty) {
                return true;
            }
        }
        match expr {
            Expression::Identifier { name, .. } => {
                self.local_var_types
                    .get(name.as_str())
                    .is_some_and(crate::ir::formal_predicates::is_windjammer_text_type)
                    || self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    })
                    || self.str_ref_optimized_params.contains(name.as_str())
                    || self.emitted_rust_ref_formals.contains(name.as_str())
            }
            Expression::Literal {
                value: crate::parser::Literal::String(_),
                ..
            } => true,
            _ => false,
        }
    }

    /// Generate code for macro invocation expression
    /// Handles format!, println!, vec!, and other macros with special semantics
    pub(in crate::codegen::rust) fn generate_macro_invocation(
        &mut self,
        is_repeat: bool,
        name: &str,
        args: &[&Expression<'ast>],
        delimiter: &crate::parser::MacroDelimiter,
    ) -> String {
        use crate::parser::{Literal, MacroDelimiter};

        // Macro arguments must never have context-level string coercion applied.
        // format!("...".to_string(), ...) is invalid Rust (requires literal first arg).
        let prev_coerce = self.coerce_string_literals_to_owned;
        self.coerce_string_literals_to_owned = false;
        let prev_match_arm = self.in_match_arm_needing_string;
        self.in_match_arm_needing_string = false;
        let prev_suppress = self.suppress_string_conversion.get();
        self.suppress_string_conversion.set(true);

        // never lower `format!` to `write!(&mut __s).unwrap()` (Rust leakage).
        // Capacity hints stay recorded for a future WJ-native prealloc, not rustc `write!`.

        // Special case: if this is println!/eprintln!/print!/eprint! and first arg is format!, flatten it
        let should_flatten = (name == "println"
            || name == "eprintln"
            || name == "print"
            || name == "eprint")
            && !args.is_empty()
            && matches!(&args[0], Expression::MacroInvocation { name: macro_name, .. } if macro_name == "format");

        // The arguments of a print/format macro are values (`${if c { a } else { b }}`): their branches
        // produce the value instead of being statements ending in `;`.
        let args_are_values = matches!(name, "println" | "eprintln" | "print" | "eprint" | "format");
        let prev_expression_ctx = self.in_expression_context;
        if args_are_values {
            self.in_expression_context = true;
        }
        // `[x; n]` has one element, then the count
        let elements = if is_repeat { args.len().min(1) } else { args.len() };
        let arg_strs: Vec<String> = if should_flatten {
            // Flatten format! macro arguments into the print macro
            if let Expression::MacroInvocation {
                is_repeat: _,
                args: format_args,
                ..
            } = &args[0]
            {
                format_args
                    .iter()
                    .map(|e| self.generate_expression(e))
                    .collect()
            } else {
                args.iter().map(|e| self.generate_expression(e)).collect()
            }
        } else {
            // Special case: if this is println!/eprintln!/print!/eprint! with a single non-literal arg,
            // wrap it with "{}" to make it valid Rust: println!(var) -> println!("{}", var)
            // Also wrap format!() calls: println!(format!(...)) -> println!("{}", format!(...))
            if (name == "println" || name == "eprintln" || name == "print" || name == "eprint")
                && args.len() == 1
                && !matches!(
                    &args[0],
                    Expression::Literal {
                        value: Literal::String(_),
                        ..
                    }
                )
            {
                vec!["\"{}\"".to_string(), self.generate_expression(args[0])]
            } else if name == "format" && !args.is_empty() {
                let mut out = Vec::with_capacity(args.len());
                out.push(self.format_macro_template_arg(args[0]));
                for e in args.iter().skip(1) {
                    out.push(self.generate_expression(e));
                }
                out
            } else if name == "vec" && matches!(delimiter, MacroDelimiter::Brackets) {
                let mut out = self.generate_vec_macro_arg_strings(&args[..elements]);
                for count in &args[elements..] {
                    out.push(self.generate_repeat_count(count));
                }
                out
            } else {
                args.iter().map(|e| self.generate_expression(e)).collect()
            }
        };

        self.in_expression_context = prev_expression_ctx;
        self.coerce_string_literals_to_owned = prev_coerce;
        self.in_match_arm_needing_string = prev_match_arm;
        self.suppress_string_conversion.set(prev_suppress);

        // P3.671: identity string interpolation `"${s}"` → owned `String` via IR
        // coercion, never `format!("{}", s)`. Non-text Display args still use `format!`.
        //
        // Important: reuse analysis treats `format!("{}", s)` as a Read of `s`. Lowering
        // to a bare move would desync and cause E0382 on multi-use sites (notes-api
        // `qs_get("${query}", …)` twice). Interpolation yields a *fresh* owned value, so
        // owned-string Identity is upgraded to Clone (same allocation semantics as format!).
        if name == "format" && args.len() == 2 {
            if let Expression::Literal {
                value: crate::parser::Literal::String(tmpl),
                ..
            } = args[0]
            {
                if tmpl == "{}" && arg_strs.len() == 2
                    && self.expression_is_windjammer_text(args[1]) {
                        let actual = self.infer_actual_safety_type(args[1], &arg_strs[1]);
                        let expected =
                            safety_type_from_parser_type(&Type::String, Some(OwnershipMode::Owned));
                        // Identity interp always yields a *fresh* owned `String`
                        // (format! allocation semantics). Never lower to a move of
                        // the operand: multi-use E0382 (P3.671 qs_get) and
                        // HashMap::get `&String` let-match E0308 (P3.675) when
                        // `actual` is Owned+Inferred / misclassified Owned.
                        let mut kind = compute_coercion(&actual, &expected);
                        if matches!(kind, CoercionKind::Identity) {
                            // `to_string`, not `clone`: this copy is semantic (a fresh value), so the
                            // call-site "owned arg, last use" peel of a trailing `.clone()` must not
                            // turn it into a move of the operand.
                            kind = CoercionKind::ToOwnedString;
                        }
                        return apply_coercion(&kind, &arg_strs[1], Target::Rust);
                    }
            }
        }

        if name == "thread_local" && matches!(delimiter, MacroDelimiter::Braces) && args.len() == 1
        {
            if let Expression::Block { statements, .. } = args[0] {
                let mut body = String::new();
                for stmt in statements {
                    body.push_str(&self.generate_statement(stmt));
                }
                return format!("thread_local! {{\n{body}}}");
            }
        }

        let (open, close) = match delimiter {
            MacroDelimiter::Parens => ("(", ")"),
            MacroDelimiter::Brackets => ("[", "]"),
            MacroDelimiter::Braces => ("{", "}"),
        };

        // WINDJAMMER FIX: vec![value; count] repeat syntax
        // The parser sets is_repeat=true for vec![x; n] syntax
        // Use semicolon for repeat, comma for regular args
        let separator = if is_repeat { "; " } else { ", " };

        // WINDJAMMER FIX: Element coercion in vec![]
        // When context expects `Vec<string>`, each element must own as `String`:
        // string literals → `.to_string()`, ints → `.to_string()`, etc.
        // Signature/type-driven via IR `compute_coercion` (same as Vec::push).
        let final_arg_strs: Vec<String> =
            if name == "vec" && matches!(delimiter, MacroDelimiter::Brackets) {
                let expected_elem = self.vec_macro_expected_element_type();
                arg_strs
                    .iter()
                    .enumerate()
                    .map(|(idx, s)| {
                        if let Some(ref exp_ty) = expected_elem {
                            if idx < elements {
                                return self.coerce_vec_macro_element(args[idx], s, exp_ty);
                            }
                        }
                        // Untyped vec!: Windjammer text elements are owned `String`s (a string literal, or a module
                        // `const …: string`, which lowers to `&'static str`), like every other `string` value.
                        if idx < elements
                            && (matches!(args[idx], Expression::Literal { value: Literal::String(_), .. })
                                || self.expression_is_static_str_value(args[idx]))
                                && !s.ends_with(".to_string()") {
                                    return format!("{}.to_string()", s);
                                }
                        s.clone()
                    })
                    .collect()
            } else {
                arg_strs
            };

        // CLONE-USE-AFTER-MOVE: a `vec![..]` element is consumed; a binding read again later is copied.
        let final_arg_strs: Vec<String> = if name == "vec" && !is_repeat {
            final_arg_strs.into_iter().zip(args.iter()).map(|(s, a)| self.copy_if_read_again_at(a, s, super::move_at_last_use::MoveSite::Element)).collect()
        } else {
            final_arg_strs
        };
        format!(
            "{}!{}{}{}",
            name,
            open,
            final_arg_strs.join(separator),
            close
        )
    }

    pub(in crate::codegen::rust) fn generate_string_concat(
        &mut self,
        left: &Expression<'ast>,
        right: &Expression<'ast>,
    ) -> String {
        let mut parts = Vec::new();
        string_analysis::collect_concat_parts_static(left, &mut parts);
        string_analysis::collect_concat_parts_static(right, &mut parts);

        let use_additive = parts
            .iter()
            .any(string_analysis::expression_produces_string);

        if use_additive {
            let mut acc = self.generate_expression(&parts[0]);
            // `&str + ..` is not an operator in Rust: start the additive chain from an owned String.
            if acc.starts_with('"') && acc.ends_with('"') && !acc[1..acc.len() - 1].contains('"') {
                acc = format!("String::from({acc})");
            }
            for _part in parts.iter().skip(1) {
                let rhs = self.generate_expression(_part);
                // Additive chain is `String + &str + &str…`. Literals that stay as
                // `"…" ` are already `&str`; literals coerced to `String::from("…")`
                // still need `&`. Locals (`label_html`) always need `&`.
                let rhs_already_str_ref = rhs.starts_with('&')
                    || (rhs.starts_with('"')
                        && !rhs.contains("String::")
                        && !rhs.contains(".to_string()"));
                acc = if acc.starts_with('&') && !acc.starts_with("&mut ") {
                    let owned = acc.trim_start_matches('&');
                    if rhs_already_str_ref {
                        format!("{owned}.clone() + {rhs}")
                    } else {
                        format!("{owned}.clone() + &{rhs}")
                    }
                } else if rhs_already_str_ref {
                    format!("{acc} + {rhs}")
                } else {
                    format!("{acc} + &{rhs}")
                };
            }
            return acc;
        }

        let format_str = "{}".repeat(parts.len());
        let mut args = Vec::new();
        for expr in &parts {
            // format! placeholders accept &str — never emit `.into()` on literal args.
            args.push(self.format_macro_template_arg(expr));
        }
        format!("format!(\"{}\", {})", format_str, args.join(", "))
    }

    /// First argument to `format!` must stay a string literal (never `.to_string()`).
    pub(in crate::codegen::rust) fn format_macro_template_arg(
        &mut self,
        expr: &Expression<'ast>,
    ) -> String {
        use crate::parser::Literal;
        if let Expression::Literal { value, .. } = expr {
            if matches!(value, Literal::String(_)) {
                return self.generate_literal(value);
            }
        }
        self.generate_expression(expr)
    }
}
