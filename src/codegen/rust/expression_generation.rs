//! Expression Generation Module
//!
//! Handles generation of Rust code for all expression types:
//! - Literals, identifiers, binary/unary operations
//! - Function and method calls
//! - Field access, index access
//! - Struct/array/map literals
//! - Closures, blocks, match expressions
//! - Cast, try, await, range expressions

use crate::analyzer::OwnershipMode;
use crate::parser::*;

use super::constant_folding;
use super::float_type_utilities;
use super::pattern_analysis;
use super::CodeGenerator;

#[allow(clippy::collapsible_match, clippy::collapsible_if)]
impl<'ast> CodeGenerator<'ast> {
    /// Field-type map is keyed by the struct's declared name (`GpuVertex`); literals may use a
    /// qualified path (`ffi::GpuVertex`). Try full path, then the last `::` segment.
    pub(in crate::codegen::rust) fn lookup_struct_field_types(
        &self,
        struct_name: &str,
    ) -> Option<&std::collections::HashMap<String, Type>> {
        if let Some(fields) = self.struct_field_types.get(struct_name) {
            return Some(fields);
        }
        // impl `ObjectPool<T>` uses parent_type `ObjectPool<T>` but struct
        // field maps are keyed by the declared name `ObjectPool`.
        let base_without_generics = struct_name.split('<').next().unwrap_or(struct_name);
        if base_without_generics != struct_name {
            if let Some(fields) = self.struct_field_types.get(base_without_generics) {
                return Some(fields);
            }
        }
        if let Some(short) = struct_name.rsplit("::").next() {
            let short_base = short.split('<').next().unwrap_or(short);
            if short != struct_name {
                if let Some(fields) = self.struct_field_types.get(short) {
                    return Some(fields);
                }
            }
            if short_base != short {
                if let Some(fields) = self.struct_field_types.get(short_base) {
                    return Some(fields);
                }
            }
            if let Some(src_root) = self.library_source_root.as_ref() {
                if !self.current_wj_file.as_os_str().is_empty() {
                    if let Some(module_path) =
                        crate::analyzer::type_collector::wj_file_to_module_path(
                            src_root,
                            &self.current_wj_file,
                        )
                    {
                        let key = crate::type_inference::struct_field_registry::qualify_struct_key(
                            &module_path,
                            short,
                        );
                        if let Some(fields) = self.struct_field_types.get(&key) {
                            return Some(fields);
                        }
                    }
                }
            }
            let suffix = format!("::{short}");
            for (key, fields) in &self.struct_field_types {
                if key.ends_with(&suffix) {
                    return Some(fields);
                }
            }
        }
        None
    }

    /// Inside `S { field: [...] }`, returns element type `T` when `field` is `[T; N]`.
    /// Struct-literal field whose declared type is a `Vec`/list (ADR-0014 list literal).
    pub(in crate::codegen::rust) fn struct_field_expects_vec(&self) -> bool {
        if !self.in_struct_literal_field {
            return false;
        }
        let (Some(sn), Some(fnm)) = (
            self.current_struct_literal_name.as_deref(),
            self.current_struct_field_name.as_deref(),
        ) else {
            return false;
        };
        self.lookup_struct_field_types(sn)
            .and_then(|fields| fields.get(fnm))
            .is_some_and(Self::wraps_vec_payload)
    }

    /// A `Vec`/list type, or an `Option`/`Result` whose payload is one (`tags: Some([..])` on an `Option<Vec<T>>` field:
    /// the list literal inside the constructor is the field's `Vec`).
    fn wraps_vec_payload(t: &Type) -> bool {
        match t {
            Type::Option(inner) => Self::wraps_vec_payload(inner),
            Type::Result(ok, _) => Self::wraps_vec_payload(ok),
            other => crate::type_classification::type_is_vec_container(other),
        }
    }

    pub(in crate::codegen::rust) fn struct_array_field_element_type(&self) -> Option<Type> {
        if !self.in_struct_literal_field {
            return None;
        }
        let sn = self.current_struct_literal_name.as_deref()?;
        let fnm = self.current_struct_field_name.as_deref()?;
        let fields = self.lookup_struct_field_types(sn)?;
        match fields.get(fnm)? {
            Type::Array(inner, _) => Some((**inner).clone()),
            _ => None,
        }
    }

    // Helper method for expressions that need to be evaluated without &mut self
    pub(crate) fn generate_expression_immut(&self, expr: &Expression) -> String {
        use crate::parser::ast::operators::{BinaryOp, UnaryOp};

        match expr {
            Expression::Literal { value: lit, .. } => self.generate_literal_with_context(lit, expr),
            Expression::Identifier { name, .. } => self.qualify_external_path_identifier(name),
            Expression::Unary { op, operand, .. } => {
                use crate::parser::Literal;
                // Numeric inference attaches constraints to the Unary for `-n` struct fields (score: -10).
                // Inner Literal would otherwise miss lookup and default to i32.
                if matches!(op, UnaryOp::Neg) {
                    if let Expression::Literal {
                        value: lit @ Literal::Int(_),
                        ..
                    } = &**operand
                    {
                        let s = self.generate_literal_with_context(lit, expr);
                        return format!("-{}", s);
                    }
                }

                // Strip `*` for owned Copy bindings (HashMap::get + `.copied()`
                // then user-written `Some(*v)` — same policy as `generate_unary`).
                if matches!(op, UnaryOp::Deref) {
                    if let Expression::Identifier { name, .. } = &**operand {
                        let pointee_is_copy = self
                            .infer_expression_type(operand)
                            .as_ref()
                            .is_some_and(|t| match t {
                                Type::Reference(inner) | Type::MutableReference(inner) => {
                                    self.is_type_copy(inner.as_ref())
                                }
                                other => self.is_type_copy(other),
                            });
                        let is_borrowed = self.inferred_borrowed_params.contains(name.as_str())
                            || self.borrowed_iterator_vars.contains(name);
                        let is_local_ref =
                            self.local_var_types.get(name.as_str()).is_some_and(|t| {
                                matches!(t, Type::Reference(_) | Type::MutableReference(_))
                            });
                        if pointee_is_copy && (is_borrowed || is_local_ref) {
                            return format!("*{name}");
                        }
                        if !is_borrowed && !is_local_ref && pointee_is_copy {
                            return self.generate_expression_immut(operand);
                        }
                    }
                }

                // TDD FIX: Skip explicit * deref of &String in string comparisons
                // Problem: In Rust, *(&String) yields &str (not String), breaking &str == &String
                // Solution: Just use the identifier without *, making it &String == &String
                if matches!(op, UnaryOp::Deref) && self.in_string_comparison {
                    if let Some(operand_type) = self.infer_expression_type(operand) {
                        if matches!(operand_type, Type::Reference(inner)
                            if crate::codegen::rust::types::is_windjammer_text_type(&inner))
                        {
                            // Skip the *, just generate the operand (keeping it as &String)
                            return self.generate_expression_immut(operand);
                        }
                    }
                }

                // Strip explicit & when operand is already a reference type
                // (e.g., user writes `&key` but key: str → &str, so &key = &&str)
                if matches!(op, UnaryOp::Ref) {
                    if let Some(name) = match &**operand {
                        Expression::Identifier { name, .. } => Some(name.as_str()),
                        _ => None,
                    } {
                        if self.identifier_already_ref(name)
                            || self.emitted_rust_ref_formals.contains(name)
                        {
                            return self.generate_expression_immut(operand);
                        }
                    }
                }

                let op_str = match op {
                    UnaryOp::Not => "!",
                    UnaryOp::Neg => "-",
                    UnaryOp::Ref => "&",
                    UnaryOp::MutRef => "&mut ",
                    UnaryOp::Deref => "*",
                };
                format!("({}{})", op_str, self.generate_expression_immut(operand))
            }
            Expression::Binary {
                left, op, right, ..
            } => {
                let op_str = match op {
                    BinaryOp::Add => "+",
                    BinaryOp::Sub => "-",
                    BinaryOp::Mul => "*",
                    BinaryOp::Div => "/",
                    BinaryOp::Mod => "%",
                    BinaryOp::Eq => "==",
                    BinaryOp::Ne => "!=",
                    BinaryOp::Lt => "<",
                    BinaryOp::Le => "<=",
                    BinaryOp::Gt => ">",
                    BinaryOp::Ge => ">=",
                    BinaryOp::And => "&&",
                    BinaryOp::Or => "||",
                    BinaryOp::BitAnd => "&",
                    BinaryOp::BitOr => "|",
                    BinaryOp::BitXor => "^",
                    BinaryOp::Shl => "<<",
                    BinaryOp::Shr => ">>",
                };

                // TDD FIX: Generate comparison without adding incorrect dereferences
                // When comparing &String == &String, both sides are already borrowed - no deref needed!
                // Rust's PartialEq trait handles comparisons correctly for references.
                let mut left_str = self.generate_expression_immut(left);
                let mut right_str = self.generate_expression_immut(right);

                // Auto-deref borrowed Copy operands in logical/comparison/arithmetic ops.
                // Rust match ergonomics on `&self` bind `HasGold(amount)` as `&i32`;
                // `amount > 0_i32` needs `*amount` (P3.583). Same for `&bool` in &&/||.
                if matches!(
                    op,
                    BinaryOp::And
                        | BinaryOp::Or
                        | BinaryOp::Eq
                        | BinaryOp::Ne
                        | BinaryOp::Lt
                        | BinaryOp::Le
                        | BinaryOp::Gt
                        | BinaryOp::Ge
                        | BinaryOp::Add
                        | BinaryOp::Sub
                        | BinaryOp::Mul
                        | BinaryOp::Div
                        | BinaryOp::Mod
                ) {
                    let deref_if_borrowed_copy = |expr: &Expression, s: &str| -> String {
                        if let Expression::Identifier { name, .. } = expr {
                            let borrowed = self.inferred_borrowed_params.contains(name.as_str())
                                || self.borrowed_iterator_vars.contains(name);
                            if borrowed && !s.starts_with('*') {
                                let is_copy = self
                                    .local_var_types
                                    .get(name)
                                    .map(|ty| {
                                        let inner = match ty {
                                            Type::Reference(inner)
                                            | Type::MutableReference(inner) => inner.as_ref(),
                                            other => other,
                                        };
                                        self.is_type_copy(inner)
                                    })
                                    .unwrap_or(true);
                                if is_copy {
                                    return format!("*{}", s);
                                }
                            }
                        }
                        s.to_string()
                    };
                    left_str = deref_if_borrowed_copy(left, &left_str);
                    right_str = deref_if_borrowed_copy(right, &right_str);
                }

                // Mixed int/float promotion in const/immutable expressions
                if matches!(
                    op,
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
                ) {
                    self.promote_int_to_float_in_mixed_arithmetic(
                        left,
                        right,
                        &mut left_str,
                        &mut right_str,
                    );
                }

                format!("{} {} {}", left_str, op_str, right_str)
            }
            Expression::FieldAccess { object, field, .. } => {
                format!("{}.{}", self.generate_expression_immut(object), field)
            }
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                if super::rust_stdlib_annotations::is_strip_redundant(method)
                    && arguments.is_empty()
                    && self.expression_produces_str_ref(object)
                {
                    return self.generate_expression_immut(object);
                }

                let obj_str = self.generate_expression_immut(object);

                let receiver_type_name = self
                    .mc_infer_method_receiver_type_name(object)
                    .or_else(|| self.infer_type_name(object));
                let method_signature =
                    self.mc_resolve_method_call_signature(object, method, arguments);
                let receiver_is_text = receiver_type_name.as_deref().is_some_and(|rt| {
                    rt == "String"
                        || rt == "string"
                        || rt == "str"
                        || rt.ends_with("::String")
                        || rt.ends_with("::str")
                }) || matches!(
                    object,
                    Expression::Identifier { name, .. }
                        if self.local_var_types.get(name).is_some_and(|t| {
                            crate::codegen::rust::types::is_windjammer_text_type(t)
                        }) || self.str_ref_optimized_params.contains(name)
                            || self.emitted_rust_ref_formals.contains(name)
                            || self.inferred_borrowed_params.contains(name.as_str())
                            || self.current_function_params.iter().any(|p| {
                                p.name == *name
                                    && crate::codegen::rust::types::is_windjammer_text_type(
                                        &p.type_,
                                    )
                            })
                ) || self
                    .infer_expression_type(object)
                    .as_ref()
                    .is_some_and(crate::codegen::rust::types::is_windjammer_text_type);

                let mut args: Vec<String> = arguments
                    .iter()
                    .map(|(_label, arg)| self.generate_expression_immut(arg))
                    .collect();
                for (i, arg_str) in args.iter_mut().enumerate() {
                    let (_, arg_expr) = &arguments[i];
                    if crate::codegen::rust::string_utilities::method_call_arg_expects_pattern_str(
                        method,
                        i,
                        method_signature.as_ref(),
                        receiver_type_name.as_deref(),
                        receiver_is_text,
                        &self.signature_registry,
                    ) {
                        crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
                            arg_expr,
                            arg_str,
                        );
                    }
                    // P3.402: peel `&'.'` even when Pattern formal lookup missed.
                    crate::codegen::rust::string_utilities::peel_amp_from_char_literal_arg(
                        arg_expr, arg_str,
                    );
                }

                format!("{}.{}({})", obj_str, method, args.join(", "))
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let mut func_str = self.generate_expression_immut(function);
                if matches!(function, Expression::Closure { .. }) {
                    func_str = format!("({})", func_str);
                }

                let func_name = match function {
                    Expression::Identifier { name, .. } => Some(name.as_str()),
                    Expression::FieldAccess { object, field, .. } => {
                        if let Expression::Identifier {
                            name: type_name, ..
                        } = &**object
                        {
                            Some(format!("{}::{}", type_name, field).leak() as &str)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };

                // Unified signature resolution for immut path (global + imported-runtime homonyms).
                let receiver_type = match function {
                    Expression::FieldAccess { object, .. } => self.infer_type_name(object),
                    _ => None,
                };

                let resolved_sig = match function {
                    Expression::Identifier { name, .. } => self.resolve_bare_free_call_signature(name, arguments.len()),
                    Expression::FieldAccess { object, field, .. } => {
                        if let Expression::Identifier {
                            name: type_name, ..
                        } = &**object
                        {
                            let qname = format!("{}::{}", type_name, field);
                            self.resolve_call_signature_with_global(
                                &qname,
                                receiver_type.as_deref(),
                                arguments.len(),
                            )
                        } else {
                            None
                        }
                    }
                    _ => func_name.and_then(|name| {
                        self.resolve_call_signature_with_global(
                            name,
                            receiver_type.as_deref(),
                            arguments.len(),
                        )
                    }),
                }
                .filter(|r| {
                    !matches!(
                        r.resolution_method,
                        crate::codegen::rust::call_signature_resolution::ResolutionMethod::ArgCountValidated
                    )
                });

                let param_types: Option<Vec<Type>> =
                    resolved_sig.as_ref().map(|r| r.sig.param_types.clone());

                let mut arg_strings = Vec::new();
                for (idx, (_label, arg)) in arguments.iter().enumerate() {
                    // Check if this parameter is &str
                    let param_is_str_ref = param_types.as_ref().and_then(|types| types.get(idx)).map(|t| {
                        matches!(t, Type::Reference(inner) if matches!(**inner, Type::Custom(ref name) if name == "str"))
                    }).unwrap_or(false);

                    // Check if argument is a string literal (with or without &)
                    let is_string_literal = matches!(
                        arg,
                        Expression::Literal {
                            value: crate::parser::Literal::String(_),
                            ..
                        }
                    );

                    // Also check if it's &"string"
                    let is_ref_string_literal = if let Expression::Unary {
                        op: crate::parser::UnaryOp::Ref,
                        operand,
                        ..
                    } = arg
                    {
                        matches!(
                            &**operand,
                            Expression::Literal {
                                value: crate::parser::Literal::String(_),
                                ..
                            }
                        )
                    } else {
                        false
                    };

                    // PHASE 2 CALL-SITE OPTIMIZATION: Suppress .to_string() for &str parameters
                    let old_suppress = self.suppress_string_conversion.get();
                    if param_is_str_ref && (is_string_literal || is_ref_string_literal) {
                        self.suppress_string_conversion.set(true);
                    }

                    // Generate the argument string
                    let mut arg_str = self.generate_expression_immut(arg);

                    // Restore suppress flag
                    self.suppress_string_conversion.set(old_suppress);

                    // Signature-driven: coerce into `usize` formals (no method-name lists).
                    if let Some(ref r) = resolved_sig {
                        let sig = &r.sig;
                        let sig_param_idx = sig.arg_param_index(idx);
                        let formal = sig
                            .formal_param_type(sig_param_idx)
                            .or_else(|| sig.param_types.get(sig_param_idx));
                        let already_usize = self.arg_expression_already_usize(arg);
                        let mut facts = self.arg_facts(arg);
                        crate::codegen::rust::type_casting::coerce_arg_str_for_usize_formal(
                            Some(self),
                            arg,
                            &mut arg_str,
                            &mut facts,
                            formal,
                            already_usize,
                        );
                        let arg_ty = self.infer_expression_type(arg);
                        crate::codegen::rust::type_casting::coerce_arg_str_for_i32_formal(
                            arg,
                            &mut arg_str,
                            &mut facts,
                            formal,
                            arg_ty.as_ref(),
                            Some(self.int_type_for_mixed_int_codegen(arg)),
                        );
                    }

                    // Ownership-based string coercion for instance method calls
                    // (Call(FieldAccess) path — same logic as MethodCall path)
                    if let Some(ref r) = resolved_sig {
                        let sig = &r.sig;
                        let sig_param_idx = sig.arg_param_index(idx);
                        if let Some(&ownership) = sig.param_ownership.get(sig_param_idx) {
                            match ownership {
                                crate::analyzer::OwnershipMode::Owned => {
                                    let is_str_lit = matches!(
                                        arg,
                                        Expression::Literal {
                                            value: crate::parser::Literal::String(_),
                                            ..
                                        }
                                    );
                                    if is_str_lit {
                                        let is_explicit_str_ref = sig.param_types.get(sig_param_idx)
                                            .is_some_and(|t| matches!(t, Type::Reference(inner) if
                                                matches!(&**inner, Type::String) ||
                                                matches!(&**inner, Type::Custom(s) if s == "str")
                                            ));
                                        if !is_explicit_str_ref {
                                            arg_str = format!("{}.to_string()", arg_str);
                                        }
                                    }
                                }
                                crate::analyzer::OwnershipMode::Borrowed => {
                                    if is_string_literal {
                                        let param_is_str_ref_explicit = sig.param_types.get(sig_param_idx).is_some_and(|t| {
                                            matches!(t, Type::Reference(inner) if matches!(&**inner, Type::Custom(name) if name == "str"))
                                        });
                                        if !param_is_str_ref_explicit {
                                            let param_is_string = sig.param_types.get(sig_param_idx).is_some_and(|t| {
                                                matches!(t, Type::String) || matches!(t, Type::Custom(ref name) if name == "string")
                                            });
                                            if param_is_string {
                                                arg_str = format!("&{}.to_string()", arg_str);
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }

                    arg_strings.push(arg_str);
                }

                let args_str = arg_strings.join(", ");
                format!("{}({})", func_str, args_str)
            }
            Expression::Index { object, index, .. } => {
                let mut idx_str = self.generate_expression_immut(index);
                self.maybe_cast_index_to_usize(&mut idx_str, index);
                format!("{}[{}]", self.generate_expression_immut(object), idx_str)
            }
            // For complex expressions, just output a placeholder
            // Decorators are primarily documentation/runtime checks
            _ => "true".to_string(),
        }
    }

    /// e.g., stack.item.id → "stack", self.field → "self"
    pub(in crate::codegen::rust) fn extract_root_identifier(
        &self,
        expr: &Expression,
    ) -> Option<String> {
        match expr {
            Expression::Identifier { name, .. } => Some(name.clone()),
            Expression::FieldAccess { object, .. } => self.extract_root_identifier(object),
            Expression::Index { object, .. } => self.extract_root_identifier(object),
            _ => None,
        }
    }

    /// Borrow an owned `String` field when the callee's parameter is `&str` and `should_add_ref`
    /// missed it (e.g. signature collision / edge cases).
    pub(in crate::codegen::rust) fn ensure_ref_for_owned_string_field_when_callee_expects_str(
        &self,
        method_signature: &Option<crate::analyzer::FunctionSignature>,
        sig_param_idx: usize,
        arg_to_generate: &Expression<'ast>,
        arg_str: String,
        string_literal_converted: bool,
    ) -> String {
        let callee_wants_borrowed_str = |sig: &crate::analyzer::FunctionSignature, idx: usize| {
            matches!(
                crate::codegen::rust::call_signature_resolution::effective_param_ownership(
                    sig, idx
                ),
                OwnershipMode::Borrowed,
            )
        };

        if string_literal_converted {
            return arg_str;
        }
        // Owned/`string` formal metadata must not block FieldAccess borrow when codegen
        // confirmed the callee emits `&str` / shared ref (regression-049 `replay_all(self.path)`).
        // Exception: owned plain WJ `string` contracts (trait authenticate) always pass by value.
        let owned_plain_string_formal = method_signature.as_ref().is_some_and(|sig| {
            crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
                sig, sig_param_idx,
            ) || (crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                sig, sig_param_idx,
            ) && matches!(
                sig.param_ownership.get(sig_param_idx),
                Some(OwnershipMode::Owned)
            ))
                || crate::ir::signature_bridge::call_site_expects_owned_pass(sig, sig_param_idx)
        });
        if owned_plain_string_formal {
            return arg_str;
        }
        let callee_confirmed_shared_ref = method_signature.as_ref().is_some_and(|sig| {
            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, sig_param_idx)
        });
        if !callee_confirmed_shared_ref
            && method_signature.as_ref().is_some_and(|sig| {
                sig.formal_param_type(sig_param_idx).is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && crate::codegen::rust::types::is_windjammer_text_type(t)
                }) || matches!(
                    sig.param_ownership.get(sig_param_idx),
                    Some(OwnershipMode::Owned)
                ) || sig.param_types.get(sig_param_idx).is_some_and(|t| {
                    matches!(t, Type::String)
                        || matches!(t, Type::Custom(n) if n == "string" || n == "String")
                })
            })
        {
            return arg_str;
        }
        if arg_str.starts_with('&') {
            return arg_str;
        }
        // If the argument is already a reference (str_ref_optimized param or
        // inferred borrowed), adding & would create &&str.
        if let Expression::Identifier { name, .. } = arg_to_generate {
            if self.identifier_already_ref(name) {
                return arg_str;
            }
        }
        let wants_str = crate::codegen::rust::method_call_analyzer::MethodCallAnalyzer::callee_param_is_rust_str_slice(
            method_signature,
            sig_param_idx,
        ) || method_signature
            .as_ref()
            .is_some_and(|sig| callee_wants_borrowed_str(sig, sig_param_idx));
        if !wants_str {
            return arg_str;
        }
        // When callee expects &str and arg produces an owned String, add &.
        // &String auto-derefs to &str. Skip for string literals — they are already
        // &str. After later passes strip .to_string(), bare "lit" would become
        // &"lit" (&&str), so we must also skip "lit".to_string().
        let is_bare_str_literal = arg_str.starts_with('"');
        if is_bare_str_literal {
            return arg_str;
        }
        if arg_str.starts_with('&') {
            return arg_str;
        }
        if self
            .infer_expression_type(arg_to_generate)
            .as_ref()
            .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
        {
            let mut borrowed = arg_str;
            crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(&mut borrowed);
            return borrowed;
        }
        // Only auto-borrow FieldAccess/Identifier when the callee expects a text slice
        // (`&str`). Generic Borrowed formals (`&Vec`, `&Key`) must not enter here — callers
        // that previously gated on string formals relied on that filter.
        if crate::codegen::rust::method_call_analyzer::MethodCallAnalyzer::callee_param_is_rust_str_slice(
            method_signature,
            sig_param_idx,
        ) && matches!(
            arg_to_generate,
            Expression::Identifier { .. } | Expression::FieldAccess { .. }
        ) {
            let mut borrowed = arg_str;
            crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(&mut borrowed);
            return borrowed;
        }
        arg_str
    }

    /// `match` / `if let` on `&enum` binds `&U` for Copy payloads; value contexts need `U`.
    ///
    /// Only identifiers need an explicit `*`. Field access of a Copy field through `&Struct`
    /// already yields the Copy value in Rust (`failure.status` is `i64`, not `&i64`) — emitting
    /// `*failure.status` causes E0614 (dogfood)`).
    pub(in crate::codegen::rust) fn peel_copy_ref_match_binding_for_value(
        &self,
        expr: &Expression<'ast>,
        generated: &str,
    ) -> String {
        if generated.starts_with('*') {
            return generated.to_string();
        }
        let Expression::Identifier { name, .. } = expr else {
            return generated.to_string();
        };
        // P3.583: `match self` (&self) Copy bindings are in borrowed_iterator_vars even when
        // local_var_types keeps the owned pointee (Int32) — still need `*amount > 0`.
        let borrowed_copy_binding = self.borrowed_iterator_vars.contains(name)
            && self.local_var_types.get(name).is_some_and(|ty| {
                let inner = match ty {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                self.is_type_copy(inner)
            });
        if borrowed_copy_binding {
            if generated == *name {
                return format!("*{generated}");
            }
            return format!("*({generated})");
        }
        let Some(ty) = self.infer_expression_type(expr) else {
            return generated.to_string();
        };
        let pointee = match &ty {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            _ => return generated.to_string(),
        };
        // `&str` is itself the value: `*s` would be the unsized `str`.
        if !self.is_type_copy(pointee) || matches!(pointee, Type::Custom(n) if n == "str") {
            return generated.to_string();
        }
        if self.match_arm_bindings.contains(name.as_str()) {
            // HashMap/Option match arms already lower Copy payloads as owned locals.
            return generated.to_string();
        }
        if generated == *name {
            return format!("*{generated}");
        }
        format!("*({generated})")
    }

    /// Back-compat alias for struct literal field emission.
    pub(in crate::codegen::rust) fn peel_copy_ref_binding_for_struct_field(
        &self,
        expr: &Expression<'ast>,
        generated: &str,
    ) -> String {
        self.peel_copy_ref_match_binding_for_value(expr, generated)
    }

    /// After `peel_copy_ref_binding_for_struct_field`, non-Copy `&T` bindings still need `.clone()`
    /// for owned struct fields (e.g. `Vec` from `if let E { clips, .. } = &vec[i]`).
    pub(in crate::codegen::rust) fn clone_non_copy_ref_binding_for_struct_field(
        &self,
        expr: &Expression<'ast>,
        expr_str: &str,
    ) -> String {
        if expr_str.contains(".clone()")
            || expr_str.contains(".to_string()")
            || expr_str.ends_with(".into()")
        {
            return expr_str.to_string();
        }
        let Some(ty) = self.infer_expression_type(expr) else {
            return expr_str.to_string();
        };
        match ty {
            Type::Reference(inner) | Type::MutableReference(inner) => {
                if self.is_type_copy(inner.as_ref()) {
                    expr_str.to_string()
                } else {
                    format!("{}.clone()", expr_str)
                }
            }
            _ => expr_str.to_string(),
        }
    }

    /// Check if match needs .clone() to avoid partial move from self
    pub(in crate::codegen::rust) fn match_needs_clone_for_self_field(
        &self,
        value: &Expression,
        arms: &[crate::parser::MatchArm],
    ) -> bool {
        let is_self_field = if let Expression::FieldAccess { object, .. } = value {
            matches!(&**object, Expression::Identifier { name, .. } if name == "self")
        } else {
            false
        };

        if !is_self_field {
            return false;
        }

        let has_self = self
            .current_function_params
            .iter()
            .any(|p| p.name == "self");

        if !has_self {
            return false;
        }

        arms.iter()
            .any(|arm| pattern_analysis::pattern_extracts_value(&arm.pattern))
    }

    pub(in crate::codegen::rust) fn generate_expression_with_precedence(
        &mut self,
        expr: &Expression<'ast>,
    ) -> String {
        // Wrap expressions in parentheses if they need them for proper precedence
        // when used as the object of a method call or field access
        match expr {
            Expression::Range { .. }
            | Expression::Binary { .. }
            | Expression::Closure { .. }
            | Expression::Unary { .. }
            | Expression::Cast { .. } => {
                // Unary expressions like (*entity).field need parens for correct precedence
                // Without parens: *entity.field means *(entity.field) - WRONG
                // With parens: (*entity).field means dereference then access field - CORRECT
                //
                // Cast expressions like (x as usize).method() need parens because `as` has
                // lower precedence than `.` in Rust:
                // Without parens: x as usize.method() means x as (usize.method()) - WRONG
                // With parens: (x as usize).method() - CORRECT
                format!("({})", self.generate_expression(expr))
            }
            _ => self.generate_expression(expr),
        }
    }

    // PHASE 7: Constant folding - evaluate constant expressions at compile time
    pub(crate) fn generate_expression(&mut self, expr: &Expression<'ast>) -> String {
        // RECURSION GUARD: Check depth before processing expression
        if let Err(e) = self.enter_recursion("generate_expression") {
            eprintln!("{}", e);
            return format!("/* {} */", e);
        }

        // PHASE 7: Try constant folding first
        let folded_expr = constant_folding::try_fold_constant(expr);
        let expr_to_generate = folded_expr.as_ref().unwrap_or(expr);

        let result = self
            .folded_float_literal_with_solver_width(expr, folded_expr.as_ref())
            .unwrap_or_else(|| {
                let text = self.generate_expression_impl(expr_to_generate);
                // a folded constant stands for the source expression: its printed width is the expression's
                if let Some(folded) = folded_expr.as_ref() {
                    self.note_printed_as(expr, folded);
                }
                text
            });
        let result = self.apply_solver_conversion(expr, result);
        let result = self.wrap_durable_step(expr, result);
        self.exit_recursion();
        result
    }

    /// A float literal produced by folding (`2.0 / 32768.0`) is a fresh node, so the solver's width fact for the
    /// source literals is keyed to a position the folded node does not have. Read it from the leftmost source literal.
    fn folded_float_literal_with_solver_width(
        &self,
        original: &Expression<'ast>,
        folded: Option<&Expression<'ast>>,
    ) -> Option<String> {
        let Some(Expression::Literal { value: Literal::Float(f), .. }) = folded else { return None };
        let mut leaf = original;
        loop {
            match leaf {
                Expression::Binary { left, .. } => leaf = left,
                Expression::Unary { operand, .. } => leaf = operand,
                Expression::Literal { .. } => break,
                _ => return None,
            }
        }
        let (text, width) = self.solver_float_literal(leaf, *f)?;
        self.note_printed_literal(original, Some(width));
        Some(text)
    }

    fn generate_expression_impl(&mut self, expr_to_generate: &Expression<'ast>) -> String {
        match expr_to_generate {
            Expression::Literal { value: lit, .. } => {
                self.generate_literal_with_context(lit, expr_to_generate)
            }
            Expression::Identifier { name, .. } => self.generate_identifier(name, expr_to_generate),
            Expression::Binary {
                left, op, right, ..
            } => self.generate_binary_expression(left, op, right),
            Expression::Unary { op, operand, .. } => self.generate_unary(op, operand),
            Expression::Call {
                function,
                arguments,
                ..
            } => self.generate_call_expression(function, arguments),
            Expression::MethodCall {
                object,
                method,
                type_args,
                arguments,
                ..
            } => self.generate_method_call_expression(object, method, type_args, arguments),
            Expression::FieldAccess { object, field, .. } => {
                self.generate_field_access(object, field, expr_to_generate)
            }
            // `start..` (the parser lowers an open-ended range to `std::ops::RangeFrom { start }`)
            Expression::StructLiteral { name, fields, .. }
                if name == "std::ops::RangeFrom" && fields.len() == 1 =>
            {
                format!("({}..)", self.generate_expression(fields[0].1))
            }
            Expression::StructLiteral { name, fields, .. } => {
                self.generate_struct_literal(name, fields)
            }
            Expression::MapLiteral { pairs, .. } => self.generate_map_literal(pairs),
            Expression::TryOp { expr: inner, .. } => self.generate_try_op(inner),
            Expression::Await { expr: inner, .. } => self.generate_await(inner),
            Expression::AsyncCall { expr: inner, .. } => self.generate_async_call(inner),
            Expression::SpawnCall { expr: inner, .. } => self.generate_spawn_call(inner),
            Expression::Scope { body, .. } => self.generate_scope(body),
            Expression::Select { arms, .. } => self.generate_select(arms),
            Expression::Range {
                start,
                end,
                inclusive,
                ..
            } => self.generate_range(start, end, *inclusive),
            Expression::Closure {
                parameters, body, ..
            } => self.generate_closure(parameters, body),
            Expression::Index { object, index, .. } => {
                self.generate_index(object, index, expr_to_generate)
            }
            Expression::Tuple {
                elements: exprs, ..
            } => self.generate_tuple(exprs),
            Expression::Array {
                elements: exprs, ..
            } => self.generate_array(exprs),
            Expression::MacroInvocation {
                is_repeat,
                name,
                args,
                delimiter,
                ..
            } => {
                // `vec![("a", "b")]` is a list literal like `[("a", "b")]`: the tuples in it take the slot types of the
                // declared list type (formal, return type), so a literal in a `string` slot is owned.
                let is_vec = !*is_repeat && !args.is_empty() && name == "vec";
                if is_vec {
                    let slots = self.idiom.list_elem_tuple_slots.take().or_else(|| self.return_or_argument_element_tuple_slots(args));
                    let outer = std::mem::replace(&mut self.idiom.list_elem_tuple_slots, slots);
                    let generated = self.generate_macro_invocation(*is_repeat, name, args, delimiter);
                    self.idiom.list_elem_tuple_slots = outer;
                    generated
                } else {
                    self.generate_macro_invocation(*is_repeat, name, args, delimiter)
                }
            }
            Expression::Cast { expr, type_, .. } => self.generate_cast(expr, type_),
            Expression::Block {
                statements: stmts,
                is_unsafe,
                ..
            } => self.generate_block_expr_scoped(stmts, *is_unsafe),
        }
    }

    /// Whether string literals in this context coerce to owned `String` (match arms, inference).
    #[inline]
    fn should_coerce_string_literal_to_owned(&self) -> bool {
        !self.suppress_string_conversion.get()
            && (self.in_match_arm_needing_string || self.coerce_string_literals_to_owned)
    }

    pub(super) fn generate_literal_with_context(
        &self,
        lit: &Literal,
        expr: &Expression<'ast>,
    ) -> String {
        let (text, width) = self.literal_text_and_width(lit, expr);
        if matches!(lit, Literal::Int(_) | Literal::IntSuffixed(..) | Literal::Wide(_) | Literal::Float(_)) {
            self.note_printed_literal(expr, width);
        }
        text
    }

    /// A literal's Rust text and the numeric width its suffix names (`None`: printed bare).
    fn literal_text_and_width<'s>(
        &'s self,
        lit: &'s Literal,
        expr: &Expression<'ast>,
    ) -> (String, Option<&'s str>) {
        // Expression-level type inference for numeric literals via UnifiedNumericInference.
        match lit {
            Literal::String(_) => {
                let base = crate::codegen::rust::literals::generate_literal(lit);
                if self.should_coerce_string_literal_to_owned() {
                    (crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(&base), None)
                } else {
                    (base, None)
                }
            }
            Literal::Wide(_) | Literal::IntSuffixed(..) | Literal::Int(_)
                if self
                    .declared_wide_literal_width()
                    .and_then(|w| crate::codegen::rust::literals::literal_for_declared_width(lit, w))
                    .is_some() =>
            {
                let w = self.declared_wide_literal_width().expect("checked above");
                (crate::codegen::rust::literals::literal_for_declared_width(lit, w)
                    .expect("checked above"), Some(w.rust_name()))
            }
            Literal::Wide(v) => (v.to_string(), None),
            Literal::IntSuffixed(i, suffix) => {
                (crate::codegen::rust::literals::int_suffixed_literal(*i, suffix), Some(suffix.as_str()))
            }
            Literal::Int(i) => {
                // Index positions infer `usize` from context — bare literals avoid `_usize`.
                if self.in_index_context {
                    return (crate::codegen::rust::literals::generate_literal(lit), None);
                }
                // NUM-LITERAL-WIDTH: the solver fixed this literal's width from its uses.
                if let Some(suffix) =
                    self.solver_literal_width(expr).and_then(crate::codegen::rust::solver_widths::rust_int_name)
                {
                    return (crate::codegen::rust::literals::int_suffixed_literal(*i, suffix), Some(suffix));
                }
                use crate::type_inference::IntType;
                // Priority 0: explicit int/usize target from let/assign/call-arg / binary peer
                // must beat struct-field width. Otherwise `total_triangles: (total / 3) as u64`
                // leaks `u64` onto the divisor → `3_u64` while `total` is i64.
                if let Some(ctx_ty) = self
                    .assignment_int_target_type
                    .as_ref()
                    .or(self.call_arg_expected_type.as_ref())
                {
                    if let Some(it) = Self::int_type_from_assignment_target(ctx_ty) {
                        if it != IntType::Unknown {
                            return (crate::codegen::rust::literals::int_suffixed_literal(*i, it.rust_suffix()), Some(it.rust_suffix()));
                        }
                    }
                }
                if self.in_struct_literal_field {
                    if let (Some(struct_name), Some(field_name)) = (
                        &self.current_struct_literal_name,
                        &self.current_struct_field_name,
                    ) {
                        if let Some(field_type) = self
                            .lookup_struct_field_types(struct_name)
                            .and_then(|fields| fields.get(field_name))
                        {
                            if let Some(it) = Self::int_type_from_assignment_target(field_type) {
                                if it != IntType::Unknown {
                                    return (crate::codegen::rust::literals::int_suffixed_literal(*i, it.rust_suffix()), Some(it.rust_suffix()));
                                }
                            }
                        }
                    }
                }
                // Priority 1: UnifiedNumericInference (after explicit peer/assign targets).
                let inferred = if let Some(ni) = &self.numeric_inference {
                    ni.get_int_type(expr)
                } else {
                    IntType::Unknown
                };
                // Branch unification may pick `usize` from `json::len` / `.len()` while the
                // enclosing WJ `int` return casts those arms with `as i64`. Prefer `_i64`
                // literals so if/else arms stay consistent (never `0_usize` vs `len as i64`).
                // Skip when an explicit int/usize slot is in force.
                let inferred = if inferred == IntType::Usize
                    && self.assignment_int_target_type.is_none()
                    && self
                        .call_arg_expected_type
                        .as_ref()
                        .is_none_or(|t| !crate::codegen::rust::type_casting::type_is_usize(t))
                {
                    if self.current_function_return_type.as_ref().is_some_and(|t| {
                        matches!(t, Type::Int32) || matches!(t, Type::Custom(n) if n == "i32")
                    }) {
                        IntType::I32
                    } else if self.current_function_return_type.as_ref().is_some_and(|t| {
                        matches!(t, Type::Int)
                            || matches!(t, Type::Custom(n) if n == "int" || n == "i64")
                    }) {
                        IntType::I64
                    } else {
                        inferred
                    }
                } else {
                    inferred
                };
                if inferred != IntType::Unknown {
                    let suffix = inferred.rust_suffix();
                    return (crate::codegen::rust::literals::int_suffixed_literal(*i, suffix), Some(suffix));
                }
                (crate::codegen::rust::literals::generate_literal(lit), None)
            }
            Literal::Float(f) => {
                // NUM-LITERAL-WIDTH (float class): the solver fixed this literal's width from a use.
                if let Some((s, width)) = self.solver_float_literal(expr, *f) {
                    return (s, Some(width));
                }
                // Struct field annotations beat float inference (avoids `100.0_f64` in `f32` slots).
                if self.in_struct_literal_field {
                    if let (Some(struct_name), Some(field_name)) = (
                        &self.current_struct_literal_name,
                        &self.current_struct_field_name,
                    ) {
                        if let Some(field_type) = self
                            .lookup_struct_field_types(struct_name)
                            .and_then(|fields| fields.get(field_name))
                        {
                            if let Some(suffix) =
                                float_type_utilities::try_extract_float_type(field_type)
                            {
                                let s = f.to_string();
                                return (if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                                    format!("{}.0_{}", s, suffix)
                                } else {
                                    format!("{}_{}", s, suffix)
                                }, Some(suffix));
                            }
                        }
                    }
                }

                // Priority 0: explicit float target from assignment / method-call arg context
                // (receiver-driven f32 vs f64 for `.clamp(0.0, 1.0)` etc.)
                if let Some(suffix) = self
                    .assignment_float_target_type
                    .as_ref()
                    .and_then(float_type_utilities::float_literal_suffix_from_assignment_lhs)
                {
                    let s = f.to_string();
                    return (if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                        format!("{}.0_{}", s, suffix)
                    } else {
                        format!("{}_{}", s, suffix)
                    }, Some(suffix));
                }

                // Priority 1: Use inference engine results (most accurate)
                {
                    use crate::type_inference::FloatType;
                    let inferred = if let Some(ni) = &self.numeric_inference {
                        ni.get_float_type(expr)
                    } else {
                        FloatType::Unknown
                    };

                    let suffix: Option<&str> = match inferred {
                        FloatType::F32 => Some("f32"),
                        FloatType::F64 => Some("f64"),
                        FloatType::Unknown => {
                            // Same resolution order as `generate_literal_context_sensitive`, so
                            // `[f32; 3]` struct fields still get `_f32` when inference is Unknown.
                            let from_assignment =
                                self.assignment_float_target_type.as_ref().and_then(
                                    float_type_utilities::float_literal_suffix_from_assignment_lhs,
                                );
                            let from_struct_field = if let (Some(struct_name), Some(field_name)) = (
                                &self.current_struct_literal_name,
                                &self.current_struct_field_name,
                            ) {
                                self.lookup_struct_field_types(struct_name)
                                    .and_then(|fields| fields.get(field_name))
                                    .map(|ft| {
                                        float_type_utilities::extract_float_type_from_context(ft)
                                    })
                            } else {
                                None
                            };
                            let from_return =
                                self.current_function_return_type.as_ref().map(|rt| {
                                    float_type_utilities::extract_float_type_from_context(rt)
                                });
                            Some(
                                from_assignment
                                    .or(from_struct_field)
                                    .or(from_return)
                                    .unwrap_or("f64"),
                            )
                        }
                    };

                    if let Some(suffix) = suffix {
                        let s = f.to_string();
                        return (if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                            format!("{}.0_{}", s, suffix)
                        } else {
                            format!("{}_{}", s, suffix)
                        }, Some(suffix));
                    }
                }

                let suffix = self.context_float_literal_suffix();
                (self.generate_literal_context_sensitive(lit), Some(suffix))
            }
            _ => (crate::codegen::rust::literals::generate_literal(lit), None),
        }
    }

    /// Walks field/index chains to see if codegen traces to `self`.
    ///
    /// Used for `f32`/`f64` classification and E0507 `Option::map` (`self.children.map()` → `.as_ref()`).
    pub(in crate::codegen::rust) fn codegen_expression_traces_to_self(
        &self,
        expr: &Expression,
    ) -> bool {
        match expr {
            Expression::FieldAccess { object, .. } => {
                matches!(&**object, Expression::Identifier { name, .. } if name == "self")
                    || self.codegen_expression_traces_to_self(object)
            }
            Expression::Index { object, .. } => self.codegen_expression_traces_to_self(object),
            _ => false,
        }
    }

    /// Top-level field name for `self.field` / `self.field.sub…` chains.
    pub(in crate::codegen::rust) fn self_access_root_field<'a>(
        expr: &'a Expression,
    ) -> Option<&'a str> {
        match expr {
            Expression::FieldAccess { object, field, .. } => {
                if matches!(&**object, Expression::Identifier { name, .. } if name == "self") {
                    Some(field.as_str())
                } else {
                    Self::self_access_root_field(object)
                }
            }
            Expression::Unary {
                op: UnaryOp::Ref | UnaryOp::MutRef,
                operand,
                ..
            } => Self::self_access_root_field(operand),
            Expression::Index { object, .. } => Self::self_access_root_field(object),
            _ => None,
        }
    }

    /// Collect root `self.<field>` names reachable from `expr`.
    ///
    /// Returns `false` when a bare `self` appears (overlaps every field). Used so
    /// `self.recording.add_event(InputEvent::key_down(self.current_frame, …))` sees
    // nested `current_frame` inside the call.
    pub(in crate::codegen::rust) fn collect_self_access_root_fields<'a>(
        expr: &'a Expression<'a>,
        out: &mut std::collections::HashSet<&'a str>,
    ) -> bool {
        match expr {
            Expression::Identifier { name, .. } if name == "self" => false,
            Expression::FieldAccess { .. } | Expression::Index { .. } => {
                if let Some(f) = Self::self_access_root_field(expr) {
                    out.insert(f);
                }
                true
            }
            Expression::Unary {
                op: UnaryOp::Ref | UnaryOp::MutRef,
                operand,
                ..
            } => Self::collect_self_access_root_fields(operand, out),
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                if !Self::collect_self_access_root_fields(function, out) {
                    return false;
                }
                for (_, arg) in arguments {
                    if !Self::collect_self_access_root_fields(arg, out) {
                        return false;
                    }
                }
                true
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                if !Self::collect_self_access_root_fields(object, out) {
                    return false;
                }
                for (_, arg) in arguments {
                    if !Self::collect_self_access_root_fields(arg, out) {
                        return false;
                    }
                }
                true
            }
            Expression::Binary { left, right, .. } => {
                Self::collect_self_access_root_fields(left, out)
                    && Self::collect_self_access_root_fields(right, out)
            }
            Expression::StructLiteral { fields, .. } => {
                for (_, e) in fields {
                    if !Self::collect_self_access_root_fields(e, out) {
                        return false;
                    }
                }
                true
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                for e in elements {
                    if !Self::collect_self_access_root_fields(e, out) {
                        return false;
                    }
                }
                true
            }
            _ => true,
        }
    }

    /// Rust split-borrow: `self.a.method(self.b)` on different fields needs no temp extraction.
    // Also covers nested self-fields inside call args.
    pub(in crate::codegen::rust) fn disjoint_self_field_accesses(
        &self,
        receiver: &Expression,
        arg: &Expression,
    ) -> bool {
        let Some(r) = Self::self_access_root_field(receiver) else {
            return false;
        };
        let mut fields = std::collections::HashSet::new();
        if !Self::collect_self_access_root_fields(arg, &mut fields) {
            return false;
        }
        !fields.is_empty() && fields.iter().all(|a| *a != r)
    }

    /// Check if an expression involves borrowing `self` — including method calls on self.
    /// Broader than `codegen_expression_traces_to_self` which only checks field access chains.
    /// Used for self-borrow temporary extraction (E0499 prevention).
    pub(in crate::codegen::rust) fn expression_borrows_self(&self, expr: &Expression) -> bool {
        match expr {
            Expression::Identifier { name, .. } => name == "self",
            Expression::FieldAccess { object, .. } => self.expression_borrows_self(object),
            Expression::Index { object, .. } => self.expression_borrows_self(object),
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expression_borrows_self(object)
                    || arguments
                        .iter()
                        .any(|(_, arg)| self.expression_borrows_self(arg))
            }
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                self.expression_borrows_self(function)
                    || arguments
                        .iter()
                        .any(|(_, arg)| self.expression_borrows_self(arg))
            }
            Expression::Binary { left, right, .. } => {
                self.expression_borrows_self(left) || self.expression_borrows_self(right)
            }
            Expression::Unary { operand, .. } => self.expression_borrows_self(operand),
            _ => false,
        }
    }

    /// Check whether the root of a field-access chain is behind a reference.
    /// Walks up through nested FieldAccess nodes until it finds the root
    /// Identifier, then checks if that variable is a borrowed or match-bound ref.
    pub(in crate::codegen::rust) fn field_access_root_is_behind_reference(
        &self,
        expr: &Expression,
    ) -> bool {
        match expr {
            Expression::FieldAccess { object, .. } => {
                self.field_access_root_is_behind_reference(object)
            }
            Expression::Index { object, .. } => {
                // `rows[0]` when `rows: &Vec<T>` — root is behind a reference.
                self.field_access_root_is_behind_reference(object)
            }
            Expression::Identifier { name, .. } => {
                // owned `mut self` is not behind a reference — only `&self` /
                // `&mut self` emit. Prefer emit/type truth over OwnershipHint::Mut alone.
                let self_emits_owned = name == "self"
                    && !self.emitted_rust_ref_formals.contains("self")
                    && !self.current_function_params.iter().any(|p| {
                        p.name == "self"
                            && matches!(p.type_, Type::Reference(_) | Type::MutableReference(_))
                    });
                if name == "self"
                    && !self_emits_owned
                    && (self.inferred_borrowed_params.contains("self")
                        || self.inferred_mut_borrowed_params.contains("self")
                        || self.emitted_rust_ref_formals.contains("self")
                        || self.current_function_params.iter().any(|p| {
                            p.name == "self"
                                && matches!(
                                    p.ownership,
                                    crate::parser::OwnershipHint::Ref
                                        | crate::parser::OwnershipHint::Mut
                                )
                        })
                        // P3.636: multipass may emit `&mut self` via `self_receiver_upgrades`
                        // / registry refresh without re-seeding inferred_* during the body
                        // pass — still treat `self.field` as behind a reference.
                        || self.current_method_self_emits_borrowed_receiver())
                {
                    return true;
                }
                if self.emitted_rust_ref_formals.contains(name)
                    || self.inferred_borrowed_params.contains(name.as_str())
                    || self.inferred_mut_borrowed_params.contains(name)
                    || self.borrowed_iterator_vars.contains(name)
                {
                    return true;
                }
                if self
                    .local_var_types
                    .get(name.as_str())
                    .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
                {
                    return true;
                }
                // Read-only non-Copy formals are emitted as `&T` even when AST declares owned `T`.
                if name != "self" {
                    if let Some(param) = self
                        .current_function_params
                        .iter()
                        .find(|p| p.name == *name)
                    {
                        if !self.is_type_copy(&param.type_)
                            && !self.inferred_mut_borrowed_params.contains(name)
                            && (self.inferred_borrowed_params.contains(name.as_str())
                                || matches!(param.ownership, crate::parser::OwnershipHint::Ref))
                        {
                            return true;
                        }
                    }
                }
                false
            }
            _ => false,
        }
    }

    /// True when the current method emits `&self` / `&mut self` (inferred, upgraded, or
    /// registry-confirmed) — used so `self.field` into owned formals still `.clone()`.
    pub(in crate::codegen::rust) fn current_method_self_emits_borrowed_receiver(&self) -> bool {
        let Some(fn_name) = self.current_function_name.as_deref() else {
            return false;
        };
        // Prefer inferred/emitted sets already seeded for this body.
        if self.inferred_borrowed_params.contains("self")
            || self.inferred_mut_borrowed_params.contains("self")
            || self.emitted_rust_ref_formals.contains("self")
        {
            return true;
        }
        let suffix = format!("::{fn_name}");
        let upgrade_borrowed = self.self_receiver_upgrades.iter().any(|(key, mode)| {
            (key == fn_name || key.ends_with(&suffix))
                && matches!(
                    mode,
                    crate::analyzer::OwnershipMode::Borrowed
                        | crate::analyzer::OwnershipMode::MutBorrowed
                )
        });
        if upgrade_borrowed {
            return true;
        }
        let mut keys = vec![fn_name.to_string()];
        if let Some(sn) = self.current_struct_name.as_deref() {
            keys.push(format!("{sn}::{fn_name}"));
        }
        for key in &keys {
            for reg in [&self.signature_registry]
                .into_iter()
                .chain(self.global_signature_registry().into_iter())
            {
                if let Some(sig) = reg.get_signature(key) {
                    if !sig.has_self_receiver {
                        continue;
                    }
                    if matches!(
                        sig.param_ownership.first(),
                        Some(crate::analyzer::OwnershipMode::Borrowed)
                            | Some(crate::analyzer::OwnershipMode::MutBorrowed)
                    ) {
                        return true;
                    }
                    if sig
                        .emitted_rust_ref_params
                        .as_ref()
                        .and_then(|f| f.first())
                        .copied()
                        == Some(true)
                    {
                        return true;
                    }
                    if sig.param_types.first().is_some_and(|t| {
                        matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    }) {
                        return true;
                    }
                }
            }
        }
        false
    }
}
