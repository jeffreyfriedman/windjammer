//! Scalar, string and Copy struct formals the solver made `&mut` (SPEC-OWN-004): the callee reads them through the reference, a
//! place argument is written through, and a value argument becomes a fresh temporary whose writes stay in the callee.
//! Every decision reads the declared formal type and the solved parameter mode.

use super::CodeGenerator;
use crate::analyzer::{AnalyzedFunction, OwnershipMode};
use crate::parser::{Expression, Parameter, Type};

impl<'ast> CodeGenerator<'ast> {
    /// A scalar, string or Copy struct formal the analysis decided is `&mut` (`Analyzer::settle_written_params`) is spelled so.
    /// A trait impl spells its trait's formal.
    pub(in crate::codegen::rust) fn written_scalar_formal(&mut self, param: &Parameter<'ast>, analyzed: &AnalyzedFunction<'ast>) -> Option<String> {
        let spelled = crate::analyzer::written_params::is_written_through_formal(param) || self.written_copy_struct_formal(param, analyzed);
        if self.in_trait_impl
            || !spelled
            || analyzed.inferred_ownership.get(&param.name) != Some(&OwnershipMode::MutBorrowed)
        {
            return None;
        }
        self.emitted_rust_ref_formals.insert(param.name.clone());
        self.inferred_mut_borrowed_params.insert(param.name.clone());
        self.inferred_borrowed_params.remove(&param.name);
        if let Some(i) = analyzed.decl.parameters.iter().filter(|p| p.name != "self").position(|p| p.name == param.name) {
            self.current_fn_emitted_mut_arg_indices.insert(i);
        }
        Some(format!("{}: &mut {}", param.name, self.type_to_rust(&param.type_)))
    }

    /// A Copy struct formal the solver made `&mut`: whatever the body hands a writing callee (`f(h.part)`) is the caller's.
    fn written_copy_struct_formal(&self, param: &Parameter<'ast>, analyzed: &AnalyzedFunction<'ast>) -> bool {
        matches!(&param.type_, Type::Custom(n) if !analyzed.decl.type_params.iter().any(|t| t.name == *n))
            && !param.is_mutable
            && crate::ir::formal_predicates::ir_spells_value_formal(param)
            && self.is_type_copy(&param.type_)
            && self.ir_param_ownership_definitive(&param.name) == Some(OwnershipMode::MutBorrowed)
    }

    /// A by-value scalar formal the solver made `&mut` (SPEC-OWN-004): reading it is `*name`.
    /// Assignment targets write their own `*`.
    pub(in crate::codegen::rust) fn reads_through_mut_scalar_param(&self, name: &str) -> bool {
        self.inferred_mut_borrowed_params.contains(name)
            && !self.generating_assignment_target
            // a pattern or closure parameter of the same name is another binding
            && !self.user_closure_params.contains(name)
            && !self.local_variable_scopes.iter().any(|scope| scope.contains(name))
            && self.current_function_params.iter().any(|p| {
                p.name == name
                    && !matches!(p.type_, Type::Reference(_) | Type::MutableReference(_))
                    && crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
            })
    }

    /// The bare `&mut` binding behind a generated read `*x`: a tuple-field object auto-derefs (`x.0`), and a
    /// `&mut` formal takes the reborrow.
    pub(in crate::codegen::rust) fn peel_mut_scalar_read(
        &self,
        expr: &Expression<'ast>,
        generated: String,
    ) -> String {
        match expr {
            Expression::Identifier { name, .. } if self.reads_through_mut_scalar_param(name) => {
                generated.strip_prefix('*').map(str::to_string).unwrap_or(generated)
            }
            _ => generated,
        }
    }

    /// A value (not a place) passed to a declared scalar formal that is emitted `&mut`: it becomes a fresh
    /// temporary (`&mut 3_i64`). The caller has already established that the slot is `&mut`.
    fn value_arg_fills_mut_scalar_slot(
        &self,
        arg_expr: &Expression<'ast>,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        let pidx = sig.arg_param_index(arg_index);
        let scalar = sig.formal_param_type(pidx).or_else(|| sig.param_types.get(pidx)).is_some_and(|t| {
            let bare = match t {
                Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            !matches!(bare, Type::Reference(_))
                && crate::type_classification::is_copy_pass_by_value_formal(bare)
        });
        scalar
            && match arg_expr {
                Expression::Literal { .. } | Expression::Binary { .. } | Expression::Cast { .. } => true,
                Expression::Unary { op, .. } => {
                    matches!(op, crate::parser::UnaryOp::Neg | crate::parser::UnaryOp::Not)
                }
                Expression::Call { .. } | Expression::MethodCall { .. } => self
                    .infer_expression_type(arg_expr)
                    .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_))),
                _ => false,
            }
    }

    /// The argument may be emitted `&mut ..` into a `&mut` slot: a place, or a value that fills a scalar one.
    pub(in crate::codegen::rust) fn arg_fills_mut_slot(
        &self,
        arg_expr: &Expression<'ast>,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        crate::codegen::rust::expression_utilities::arg_supports_mut_borrow_coercion(arg_expr)
            || self.value_arg_fills_mut_scalar_slot(arg_expr, sig, arg_index)
    }

    /// A binding that already is `&mut T`, passed on to a `&mut T` formal: its bare name.
    pub(in crate::codegen::rust) fn bare_mut_ref_arg(&self, expr: &Expression<'ast>, emitted: String) -> String {
        let place = emitted.trim_start_matches("&mut ").trim_start_matches('&');
        match expr {
            // an earlier pass may have copied it for an owned slot
            Expression::Identifier { name, .. } if place == format!("{name}.to_string()") => name.clone(),
            _ => self.peel_mut_scalar_read(expr, place.to_string()),
        }
    }

    /// `name` passed to a `&mut` formal is the place itself: `&mut s`, never `&mut s.clone()`.
    pub(in crate::codegen::rust) fn mut_place_arg(&self, name: &str, emitted: String) -> String {
        let place = emitted.strip_prefix("&mut ").unwrap_or(&emitted).strip_suffix(".clone()");
        if place == Some(name) && self.binding_emits_owned_value(name) {
            return format!("&mut {name}");
        }
        if emitted.starts_with("&mut ") {
            return emitted;
        }
        format!("&mut {}", crate::codegen::rust::expression_utilities::borrow_base_expr(&emitted))
    }

    /// `(*x)` as a receiver: `*x.f()` is `*(x.f())`, and a bare `&mut i64` would pick the trait method of the
    /// reference (`x.min(y)` is `Ord::min` of `&mut i64`).
    pub(in crate::codegen::rust) fn mut_scalar_receiver(&mut self, object: &Expression<'ast>) -> String {
        let emitted = match object {
            Expression::Array { .. } => self.generate_walked_list(object),
            _ => self.generate_expression_with_precedence(object),
        };
        match object {
            Expression::Identifier { name, .. } if emitted.starts_with('*') && self.reads_through_mut_scalar_param(name) => {
                format!("({emitted})")
            }
            _ => emitted,
        }
    }

    /// A string literal for a `&mut String` slot is an owned temporary.
    pub(in crate::codegen::rust) fn own_string_literal_text(arg_expr: &Expression<'ast>, emitted: &mut String) {
        if crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr) && emitted.starts_with('"') && !emitted.ends_with(".to_string()") {
            emitted.push_str(".to_string()");
        }
    }
}
