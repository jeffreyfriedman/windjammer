//! Formals of text parameters: `&str`, `String` or `impl Into<String>`.

use super::{FormalSite, Step};
use crate::analyzer::OwnershipMode;
use crate::codegen::rust::CodeGenerator;
use std::ops::ControlFlow::{Break, Continue};

impl<'ast> CodeGenerator<'ast> {
    /// Text the body only reads, or never names, is `&str`; an explicit `.clone()` keeps it owned.
    pub(super) fn readonly_text_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload_stored: bool,
    ) -> Step {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        // Unused pub string placeholders (`replay_all(path)`) mirror wal-crate `&str`.
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && !payload_stored
            && func.is_pub
            && func.parent_type.is_none()
            && !self.function_return_is_text(func)
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && self.param_is_unreferenced_in_body(func.body.as_slice(), &param.name, func)
        {
            self.str_ref_optimized_params.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            return Break(format!("{}: &str", param.name));
        }
        // Readonly text-returning helpers (`temp_path`, `replay_to_lsn`) demote before
        // AsRef-runtime / port-trait owned forwards that would force `String` formals.
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && !payload_stored
            && self.function_return_is_text(func)
            && !(matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::Owned)
            ) && self.param_stored_in_owned_payload(func.body.as_slice(), &param.name))
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && !self.param_only_forwards_to_path_asref_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && (self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                || self.param_only_appears_in_formatting_macro(func.body.as_slice(), &param.name)
                || (!self.function_return_is_text(func)
                    && self.param_is_unreferenced_in_body(func.body.as_slice(), &param.name, func)))
            && !self.param_passed_as_call_argument(func.body.as_slice(), &param.name, func)
            && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
            && !analyzed.returned_parameters.contains(&param.name)
        {
            self.str_ref_optimized_params.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            return Break(format!("{}: &str", param.name));
        }
        // explicit `.clone()` into AST-owned `string` callees keeps caller `String`.
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && self.param_explicit_clone_forwards_to_undemoted_owned_wj_callee(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            return Break(format!("{}: String", param.name));
        }
        // explicit `.clone()` into demoted borrow callees keeps caller owned.
        if param.name != "self"
            && !self.is_type_copy(&param.type_)
            && !self.in_trait_impl
            && self.param_explicit_clone_forwards_to_demoted_borrow_callee(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
            return Break(format!(
                "{}: {}",
                param.name,
                self.type_to_rust(&param.type_)
            ));
        }
        Continue(())
    }

    /// Text the body passes on: owned for owned callees and runtime `AsRef` modules, `&str` for readers.
    pub(super) fn forwarded_text_formal(&mut self, site: FormalSite<'_, 'ast>) -> Step {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        // Port-trait owned `string` forwards keep caller `String` (E0053 / deps tests).
        // Skip when the body only forwards to readonly text callees (`find_index`) —
        // those siblings emit `&str` and the outer formal should match (blackboard set_*).
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            && !self.param_only_forwards_to_borrowed_text_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            return Break(format!(
                "{}: {}",
                param.name,
                self.type_to_rust(&param.type_)
            ));
        }
        // Runtime AsRef<str> forwards (`strings::is_empty` + `.len()`) keep owned
        // `String` formals before blackboard-style demotion.
        // Text-returning helpers (`parse_body` → `string`) skip this pin so
        // Phase-2 can emit `&str` — stay owned via non-text return.
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && self.param_asref_runtime_forces_owned_formal(func.body.as_slice(), &param.name, func)
        {
            let text_return_skips_asref_pin = self.function_return_is_text(func)
                && !analyzed.returned_parameters.contains(&param.name);
            if !text_return_skips_asref_pin {
                self.str_ref_optimized_params.remove(&param.name);
                self.inferred_borrowed_params.remove(&param.name);
                return Break(format!("{}: String", param.name));
            }
        }
        // Blackboard-style keys: forward only to readonly `&str` callees (`find_index`).
        // Runtime AsRef<str> (`strings::`, `db::`) keep owned WJ `string` (CSV gates).
        // Runtime AsRef<Path> (`fs::`) demote so write→load→remove can reuse paths.
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && !self.function_return_is_text(func)
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
            && (self.param_only_forwards_to_path_asref_callees(
                func.body.as_slice(),
                &param.name,
                func,
            ) || ((self.param_only_forwards_to_borrowed_text_callees(
                func.body.as_slice(),
                &param.name,
                func,
            ) || self.param_only_forwards_to_registry_borrow_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )) && !self.param_explicit_clone_forwards_to_undemoted_owned_wj_callee(
                func.body.as_slice(),
                &param.name,
                func,
            ) && !self.param_asref_runtime_forces_owned_formal(
                func.body.as_slice(),
                &param.name,
                func,
            ) && !analyzed.returned_parameters.contains(&param.name)))
        {
            self.str_ref_optimized_params.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            return Break(format!("{}: &str", param.name));
        }
        Continue(())
    }

    /// Text returned as is or only compared is `&str`; text handed to a builder is `impl Into<String>`.
    pub(super) fn compared_or_built_text_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload_stored: bool,
    ) -> Step {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        // Associated static helpers (`Self::extract_extension(path)`) that only
        // return their `string` param emit `&str` + `.to_string()` in the body.
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && self.associated_text_identity_return_may_borrow(func, param, analyzed)
        {
            self.str_ref_optimized_params.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            return Break(format!("{}: &str", param.name));
        }
        // Readonly comparison-only text helpers (`is_match(pattern, path)`) demote to
        // `&str` so loop callers can reuse owned parameters (wj-glob `filter`).
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && !payload_stored
            && self.param_has_readonly_expression_use(
                func.body.as_slice(),
                &param.name,
            )
            && !analyzed.returned_parameters.contains(&param.name)
            && !analyzed.mutated_parameters.contains(&param.name)
            && !self.param_only_forwards_to_path_asref_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_explicit_clone_forwards_to_undemoted_owned_wj_callee(
                func.body.as_slice(),
                &param.name,
                func,
            )
            // Borrowing method args (`.contains(query)`) must not block `&str`
            // demotion — only owned-callee forwards keep `String` (P3.346).
            && !self.param_passes_to_wj_owned_sibling_call(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.function_return_is_text(func)
        {
            self.str_ref_optimized_params.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            return Break(format!("{}: &str", param.name));
        }
        // Pub helpers forwarding into owned builder methods (`grid` → `value_html`).
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && !payload_stored
            && self.function_return_is_text(func)
            && self.param_pub_free_string_builder_forward(func, param)
        {
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            self.into_string_formal_params.insert(param.name.clone());
            return Break(format!("{}: impl Into<String>", param.name));
        }
        Continue(())
    }

    /// Parameters of functions that return text: `&str` when only read, `String` otherwise.
    pub(super) fn text_returning_helper_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload_stored: bool,
    ) -> Step {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        // Readonly text-returning helpers (`temp_path`) demote to `&str` so cross-
        // module literal call sites stay bare (`temp_path("recover")`).
        // Stale analyzer Owned must not block when the body only formats/reads the param.
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && !payload_stored
            && self.function_return_is_text(func)
            && !(matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::Owned)
            ) && self.param_stored_in_owned_payload(func.body.as_slice(), &param.name))
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && !self.param_only_forwards_to_path_asref_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
            && !self.param_passed_as_call_argument(func.body.as_slice(), &param.name, func)
            && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
            && !analyzed.returned_parameters.contains(&param.name)
        {
            self.str_ref_optimized_params.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            return Break(format!("{}: &str", param.name));
        }
        // Text-returning APIs (`escape_html`, `join`) keep owned `String` formals
        // even when analyzer marked str_ref_optimizable (`.replace` chains).
        if param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.in_trait_impl
            && !payload_stored
            && self.function_return_is_text(func)
            && !self.param_only_forwards_to_path_asref_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            if (self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                || self.param_only_appears_in_formatting_macro(func.body.as_slice(), &param.name))
                && !analyzed.returned_parameters.contains(&param.name)
                && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
                && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                && !self.param_used_as_owned_string_add_operand(func.body.as_slice(), &param.name)
                && !self.param_used_in_return_struct_string_field(func.body.as_slice(), &param.name)
                && !self.pub_module_api_keeps_owned_string_formal(func, param)
            {
                self.str_ref_optimized_params.insert(param.name.clone());
                self.inferred_borrowed_params.insert(param.name.clone());
                self.inferred_mut_borrowed_params.remove(&param.name);
                self.emitted_rust_ref_formals.insert(param.name.clone());
                return Break(format!("{}: &str", param.name));
            }
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            if self.param_pub_free_string_builder_forward(func, param) {
                self.into_string_formal_params.insert(param.name.clone());
                return Break(format!("{}: impl Into<String>", param.name));
            }
            return Break(format!("{}: String", param.name));
        }
        Continue(())
    }
}
