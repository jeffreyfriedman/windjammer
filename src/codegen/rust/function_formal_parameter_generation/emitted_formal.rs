//! Finishing touches on the formal: lifetime, public text types, borrow bookkeeping and the binding.

use super::FormalSite;
use crate::codegen::rust::CodeGenerator;
use crate::parser::Type;

impl<'ast> CodeGenerator<'ast> {
    /// Adds the explicit lifetime, and drops a borrow of a `Copy` type.
    pub(super) fn lifetime_and_copy_type(
        &self,
        site: FormalSite<'_, 'ast>,
        mut type_str: String,
    ) -> String {
        let FormalSite {
            param,
            func,
            analyzed,
            needs_lifetime,
            ..
        } = site;
        // WINDJAMMER LIFETIME INFERENCE: Add 'a lifetime to reference parameters
        // when the function needs explicit lifetime annotations.
        type_str = if needs_lifetime && param.name != "self" {
            if let Some(stripped) = type_str.strip_prefix("&mut ") {
                format!("&'a mut {}", stripped)
            } else if let Some(stripped) = type_str.strip_prefix("&") {
                format!("&'a {}", stripped)
            } else {
                type_str
            }
        } else {
            type_str
        };

        // Copy scalars (`int`/`float`/`bool`/`usize`): never emit `&T` / read-only `&mut T`.
        // Peel `Reference(T)` so demoted `&usize` still yields owned `usize`.
        // Copy aggregates: strip spurious readonly `&T` from field reads; keep `&mut T`
        // for direct mutation and passthrough to mutating callees.
        if param.name != "self" && type_str.starts_with('&') {
            let bare = match &param.type_ {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            if crate::type_classification::is_copy_pass_by_value_formal(bare)
                && !matches!(bare, Type::Reference(_) | Type::MutableReference(_))
                && !analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.field_mutated_parameters.contains(&param.name)
            {
                type_str = self.type_to_rust(bare);
            } else if !type_str.starts_with("&mut ")
                && self.is_type_copy(bare)
                && !crate::type_classification::is_copy_pass_by_value_formal(bare)
                && !crate::analyzer::field_enum_borrow::param_only_used_as_field_enum_match_scrutinee(
                    &param.name,
                    func.body.as_slice(),
                )
                && !self.inferred_borrowed_params.contains(&param.name)
                && !self.emitted_rust_ref_formals.contains(&param.name)
            {
                type_str = self.type_to_rust(bare);
            }
        }
        type_str
    }

    /// Public text formals: owned across modules, `impl Into<String>` for builders.
    pub(super) fn public_text_type(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload_stored: bool,
        mut type_str: String,
    ) -> String {
        let FormalSite { param, func, .. } = site;
        // Public crate API: never emit demoted `&str` for WJ `string` formals —
        // cross-module callers pass owned fields (`req.path`) before defining-module
        // demotion is visible at the call site (hexagonal HTTP adapters).
        // Readonly text-return helpers (`temp_path`, `replay_all`) still demote so
        // cross-module literals stay bare (`temp_path("recover")`).
        let readonly_text_return_pub = func.is_pub
            && func.parent_type.is_none()
            && self.function_return_is_text(func)
            && self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
            && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
            && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name);
        if param.name != "self"
            && type_str.starts_with('&')
            && !type_str.starts_with("&mut ")
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && self.pub_module_api_keeps_owned_string_formal(func, param)
            && !readonly_text_return_pub
        {
            type_str = self.type_to_rust(&param.type_);
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.remove(&param.name);
        }

        // windjammer-ui / Rust interop: pub builder formals that store owned `string`
        // into payload fields accept `&str` via `impl Into<String>`.
        // `keep_concrete` blocks `&str` demotion only — builder-forward Into still
        // wins so `render_grid("$1", …)` typechecks (P3.601).
        // P3.589: P3.587 extended `pub_module_api_keeps_owned_string_formal` to
        // methods (notes-api `handle`); that must not block impl builders
        // (`StatusChip::new` / `.label`) from emitting `impl Into<String>`.
        let keep_concrete_pub_free_string = func.parent_type.is_none()
            && self.pub_module_api_keeps_owned_string_formal(func, param);
        let builder_into = self.param_pub_free_string_builder_forward(func, param);
        let into_string_eligible = builder_into
            || (!keep_concrete_pub_free_string
                && self.param_should_emit_into_string_formal(func, param, payload_stored));
        if param.name != "self"
            && into_string_eligible
            && (type_str == "String"
                || type_str == "&str"
                || type_str.starts_with("&'a str")
                || type_str.ends_with(" str"))
        {
            type_str = "impl Into<String>".to_string();
            self.into_string_formal_params.insert(param.name.clone());
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.remove(&param.name);
        }
        type_str
    }

    /// Keeps the borrow sets that call sites read in line with the emitted formal.
    pub(super) fn record_emitted_formal(&mut self, site: FormalSite<'_, 'ast>, type_str: &str) {
        let FormalSite {
            param,
            param_idx,
            func,
            ..
        } = site;
        // Keep call-site borrow tracking aligned with emitted Rust formals.
        // `name: &String` must not get `contains(&name)` at call sites.
        if param.name != "self" {
            if type_str.starts_with("&mut ") || type_str.starts_with("&'a mut ") {
                self.emitted_rust_ref_formals.insert(param.name.clone());
                self.inferred_mut_borrowed_params.insert(param.name.clone());
                self.inferred_borrowed_params.remove(&param.name);
                if param.name != "self" {
                    let user_arg_idx = func
                        .parameters
                        .iter()
                        .filter(|p| p.name != "self")
                        .position(|p| p.name == param.name)
                        .unwrap_or(param_idx);
                    self.current_fn_emitted_mut_arg_indices.insert(user_arg_idx);
                }
            } else if type_str.starts_with('&') {
                self.emitted_rust_ref_formals.insert(param.name.clone());
                self.inferred_borrowed_params.insert(param.name.clone());
                self.inferred_mut_borrowed_params.remove(&param.name);
                if type_str == "&str"
                    || type_str.starts_with("&'a str")
                    || type_str.ends_with(" str")
                {
                    self.str_ref_optimized_params.insert(param.name.clone());
                }
            } else {
                self.emitted_rust_ref_formals.remove(&param.name);
                // Owned emitted formal: stale analyzer borrow metadata must not
                // suppress call-site `&` (dogfood put_value → key_in_latest_base(&key)).
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
                self.str_ref_optimized_params.remove(&param.name);
                if param.name != "self" {
                    let user_arg_idx = func
                        .parameters
                        .iter()
                        .filter(|p| p.name != "self")
                        .position(|p| p.name == param.name)
                        .unwrap_or(param_idx);
                    self.current_fn_emitted_mut_arg_indices
                        .remove(&user_arg_idx);
                }
            }
        }
    }

    /// The binding in front of the type: `mut`, the `_` of an unused name, or a pattern.
    pub(super) fn bound_formal(
        &self,
        site: FormalSite<'_, 'ast>,
        type_str: String,
        copy_mut_as_owned: bool,
    ) -> String {
        let FormalSite {
            param,
            func,
            unused_params,
            ..
        } = site;
        // TDD FIX: Auto-infer `mut` for owned parameters
        // THE WINDJAMMER WAY: Users don't track mutability - the compiler does.
        // If a parameter has mutating method calls or field mutations,
        // the binding needs `mut` even if not explicitly written.
        let auto_needs_mut = param.name != "self"
            && !param.is_mutable
            && matches!(type_str.as_str(), s if !s.starts_with("&"))
            && (self.variable_needs_mut(&param.name) || copy_mut_as_owned);
        let mut_prefix = if (param.is_mutable || auto_needs_mut) && !type_str.starts_with('&') {
            "mut "
        } else {
            ""
        };

        // Prefix unused formals with `_` for rustc — but keep pub API names stable
        // (`replay_all(path: &str)` must match cross-crate signature gates).
        let display_name = if unused_params.contains(&param.name) && !func.is_pub {
            format!("_{}", param.name)
        } else {
            param.name.clone()
        };

        // Check if this is a pattern parameter
        if let Some(pattern) = &param.pattern {
            // Generate pattern: type syntax
            format!(
                "{}{}: {}",
                mut_prefix,
                self.generate_pattern(pattern),
                type_str
            )
        } else {
            // Simple name: type syntax
            format!("{}{}: {}", mut_prefix, display_name, type_str)
        }
    }
}
