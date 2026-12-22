//! The Rust type of a formal, from its ownership mode.

use super::{FormalFacts, FormalSite, RegistryFacts};
use crate::analyzer::OwnershipMode;
use crate::codegen::rust::formal_slot::sig_formal_slot;
use crate::codegen::rust::CodeGenerator;
use crate::parser::Type;

impl<'ast> CodeGenerator<'ast> {
    /// The type of an owned formal, without a borrow inference left on it.
    pub(super) fn owned_mode_type(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
    ) -> String {
        let FormalSite { param, .. } = site;
        let FormalFacts { formal_type, .. } = facts;
        // Body inference may leave `formal_type` as `Reference(T)`
        // while facade/forward-ref ownership stays Owned — emit `T`.
        let emit_ty = if matches!(formal_type, Type::Reference(_) | Type::MutableReference(_))
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
        {
            &param.type_
        } else if crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
        {
            &param.type_
        } else {
            formal_type
        };
        self.type_to_rust(emit_ty)
    }

    /// `&mut T`, or the owned type when the parameter is only forwarded to owned callees.
    pub(super) fn mut_borrowed_mode_type(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        registry: RegistryFacts,
    ) -> String {
        let FormalSite { param, func, .. } = site;
        let FormalFacts { formal_type, .. } = facts;
        let RegistryFacts {
            registry_ownership, ..
        } = registry;
        // Prefer owned `mut T` for owned sibling / forward-only
        // bodies, and for AppDeps-style `&self` port facades.
        // Nested `&mut self` field methods stay `&mut T`.
        let bare_wj = !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_));
        let prefer_owned_mut = bare_wj
            && !self.param_passed_to_mut_borrowing_callee(func.body.as_slice(), &param.name, func)
            && (self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            ) || self.param_passes_to_wj_owned_sibling_call(
                func.body.as_slice(),
                &param.name,
                func,
            ) || self.param_is_owned_mut_field_method_facade(
                func.body.as_slice(),
                &param.name,
                func,
            ))
            && (!matches!(registry_ownership, Some(OwnershipMode::MutBorrowed))
                || self.param_only_forwards_to_emitted_owned_callees(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ));
        if prefer_owned_mut {
            // Analyzer may leave `formal_type` as
            // `MutableReference(T)` while WJ source is bare `T`.
            // Prefer the bare AST type so we emit `mut T` /
            // `T`, not `&mut T` (dogfood).
            let emit_ty = if matches!(formal_type, Type::Reference(_) | Type::MutableReference(_)) {
                &param.type_
            } else {
                formal_type
            };
            self.type_to_rust(emit_ty)
        } else {
            // Peel so we never emit nested `&mut &mut T`.
            let inner = match formal_type {
                Type::Reference(t) | Type::MutableReference(t) => t.as_ref(),
                other => other,
            };
            format!("&mut {}", self.type_to_rust(inner))
        }
    }

    /// A borrowed `Copy` type is passed by value, unless the formal was emitted as a reference.
    pub(super) fn borrowed_copy_type(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
    ) -> String {
        let FormalSite { param, .. } = site;
        let FormalFacts { formal_type, .. } = facts;
        // Copy-by-value: owned formal + call-site borrow, except
        // field-projection-only aggregates (`run_query` → `&Graph`).
        // Peel `Reference(T)` so we never emit `&usize` when the
        // AST declared bare `usize` (auto_ref_deref_copy).
        let bare = match formal_type {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        if self.emitted_rust_ref_formals.contains(&param.name)
            && !crate::type_classification::is_copy_pass_by_value_formal(bare)
        {
            format!("&{}", self.type_to_rust(bare))
        } else {
            self.type_to_rust(bare)
        }
    }

    /// `&T`; `Copy` scalars, maps and sets stay as they are.
    pub(super) fn borrowed_mode_type(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        ownership_mode: OwnershipMode,
    ) -> String {
        let FormalSite { param, func, .. } = site;
        let FormalFacts {
            trait_impl_owned_string,
            formal_type,
            ..
        } = facts;
        let bare = match formal_type {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        // Scalar Copy formals declared as `usize`/`i32`/… stay
        // pass-by-value even when body analysis marked Borrowed
        // (auto_ref_deref_copy — callers pass values, Rust auto-borrows).
        if crate::type_classification::is_copy_pass_by_value_formal(bare)
            && !matches!(bare, Type::Reference(_) | Type::MutableReference(_))
            && !matches!(bare, Type::String)
            && !matches!(
                bare,
                Type::Custom(n) if n == "string" || n == "str"
            )
        {
            self.emitted_rust_ref_formals.remove(&param.name);
            self.str_ref_optimized_params.remove(&param.name);
            self.type_to_rust(bare)
        } else {
            let is_string = matches!(formal_type, Type::String)
                || matches!(formal_type, Type::Custom(ref name) if name == "string");
            if is_string
                && !trait_impl_owned_string
                && self.pub_module_api_keeps_owned_string_formal(func, param)
            {
                // Public API keeps owned `string` even when body analysis
                // / IR marked Borrowed (unused path → &str races callers).
                // P3.590: clear emitted_rust_ref_formals too — otherwise
                // metadata keeps emitted_rust_ref_params=true while the
                // formal is `String`, and callers emit `&path` → E0308.
                self.str_ref_optimized_params.remove(&param.name);
                self.inferred_borrowed_params.remove(&param.name);
                self.emitted_rust_ref_formals.remove(&param.name);
                self.type_to_rust(&param.type_)
            } else if is_string && !trait_impl_owned_string {
                self.borrowed_text_type(site, facts, ownership_mode)
            } else if is_string && trait_impl_owned_string {
                // E0053: trait contract is owned String, not &String.
                self.type_to_rust(formal_type)
            } else if crate::codegen::rust::stdlib_method_traits::is_map_type(formal_type)
                || crate::codegen::rust::stdlib_method_traits::is_set_type(formal_type)
                || matches!(formal_type, Type::Reference(_))
            {
                // Bare HashMap/Set formals stay owned, and a declared `&T` is already the borrow (IR/signature_bridge
                // contract). Readonly `.get()` must not flip to `&HashMap`
                // while call sites still pass owned maps.
                self.type_to_rust(formal_type)
            } else {
                format!("&{}", self.type_to_rust(formal_type))
            }
        } // end scalar-copy else
    }

    /// Borrowed text: `&str`, `&String` for `@string_ref` and element searches, `String` where a key or an
    /// owned callee needs it.
    fn borrowed_text_type(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        ownership_mode: OwnershipMode,
    ) -> String {
        let FormalSite {
            param,
            param_idx,
            func,
            ..
        } = site;
        let FormalFacts {
            payload_stored,
            payload_forces_owned,
            formal_type,
            ..
        } = facts;
        // Only force owned `String` when explicitly marked
        // (collection_key_owned_params) or when
        // `is_collection_key_owned_param` agrees — that helper
        // already respects str_ref / inferred Borrowed so
        // HashMap lookup keys can emit `&str` and avoid
        // `get(&key)` double-ref on an already-borrowed formal.
        if self.collection_key_owned_params.contains(&param.name)
            || self.is_collection_key_owned_param(param, func)
            || self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            || self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            self.emitted_rust_ref_formals.remove(&param.name);
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            self.type_to_rust(formal_type)
        } else if param.pins_string_ref()
            || self.param_passed_to_slice_search_string_elem(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            // @string_ref and Vec<String>::contains need &String.
            "&String".to_string()
        } else {
            let registry_str_ref = self
                .get_signature_with_global(&func.name)
                .and_then(|sig| sig.param_types.get(sig_formal_slot(func, sig, param_idx)))
                .is_some_and(|ty| {
                    matches!(
                        ty,
                        Type::Reference(inner)
                            if matches!(
                                &**inner,
                                Type::Custom(n) if n == "str"
                            )
                    )
                });
            let registry_string_ref = self
                .get_signature_with_global(&func.name)
                .and_then(|sig| sig.param_types.get(sig_formal_slot(func, sig, param_idx)))
                .is_some_and(|ty| {
                    crate::codegen::rust::string_utilities::param_is_rust_string_ref(ty)
                });
            if registry_string_ref {
                if param.pins_string_ref()
                    || self.param_passed_to_slice_search_string_elem(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                    || self.param_passed_to_string_ref_formal_callee(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                {
                    "&String".to_string()
                } else {
                    "&str".to_string()
                }
            } else if self.param_passed_to_slice_search_string_elem(
                func.body.as_slice(),
                &param.name,
                func,
            ) || self.param_passed_to_string_ref_formal_callee(
                func.body.as_slice(),
                &param.name,
                func,
            ) {
                "&String".to_string()
            } else if (self.str_ref_optimized_params.contains(&param.name) || registry_str_ref)
                && ownership_mode != OwnershipMode::Owned
                && !payload_stored
            {
                // Discard-only / unused `string` formals: analyzer may
                // still say Owned (move into `let _ = path`) — trust
                // str_ref_optimized / registry &str over that.
                "&str".to_string()
            } else if (payload_stored || payload_forces_owned)
                && !self
                    .current_ir_function
                    .as_ref()
                    .is_some_and(|ir| ir.str_ref_params.contains(&param.name))
            {
                // Builder/setter: WJ formal is owned `string` stored
                // into an owned field — never default to `&str`
                // unless IR explicitly listed the param in str_ref_params.
                self.type_to_rust(&param.type_)
            } else {
                // Default borrowed string formals to &str
                // (idiomatic Rust, accepts both String and &str).
                // &String is only emitted by the @string_ref /
                // slice-search guard above.
                "&str".to_string()
            }
        }
    }
}
