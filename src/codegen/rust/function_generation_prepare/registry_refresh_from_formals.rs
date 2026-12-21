//! Refresh method and free-function registry signatures from the formals actually emitted.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Overlay signature-registry convergence onto a method-index stub.
    ///
    /// When `emitted_rust_ref_params` is set, trust the codegen-confirmed contract fully.
    /// Otherwise only *upgrade* stale AST Owned stubs to analyzer Borrowed/MutBorrowed
    /// (and Borrowed → MutBorrowed). Never downgrade MutBorrowed — that breaks mut
    /// passthrough inference (`setup(renderer)` → `&mut Renderer`).
    pub(super) fn merge_registry_sig_into_method_sig(
        sig: &mut crate::analyzer::FunctionSignature,
        reg: &crate::analyzer::FunctionSignature,
    ) {
        use crate::analyzer::OwnershipMode;

        if reg.emitted_rust_ref_params.is_some() {
            sig.emitted_rust_ref_params = reg.emitted_rust_ref_params.clone();
            sig.param_types = reg.param_types.clone();
            sig.param_ownership = reg.param_ownership.clone();
            if !reg.formal_param_types.is_empty() {
                sig.formal_param_types = reg.formal_param_types.clone();
            }
            if reg.forwarding_borrow_params.is_some() {
                sig.forwarding_borrow_params = reg.forwarding_borrow_params.clone();
            }
            return;
        }

        let len = sig
            .param_ownership
            .len()
            .min(reg.param_ownership.len())
            .min(sig.param_types.len())
            .min(reg.param_types.len());
        for i in 0..len {
            let stub = sig.param_ownership[i];
            let analyzed = reg.param_ownership[i];
            let upgrade = matches!((stub, analyzed), (OwnershipMode::Owned, OwnershipMode::Borrowed | OwnershipMode::MutBorrowed) | (OwnershipMode::Borrowed, OwnershipMode::MutBorrowed));
            if upgrade {
                sig.param_ownership[i] = analyzed;
                sig.param_types[i] = reg.param_types[i].clone();
            } else if matches!(stub, OwnershipMode::Owned)
                && matches!(
                    &reg.param_types[i],
                    Type::Reference(_) | Type::MutableReference(_)
                )
            {
                // Analyzer wrapped the formal as `&T`/`&mut T` while ownership stayed Owned.
                sig.param_types[i] = reg.param_types[i].clone();
                if matches!(reg.param_types[i], Type::MutableReference(_)) {
                    sig.param_ownership[i] = OwnershipMode::MutBorrowed;
                } else if matches!(reg.param_types[i], Type::Reference(_)) {
                    sig.param_ownership[i] = OwnershipMode::Borrowed;
                }
            }
        }
        if !reg.formal_param_types.is_empty() && sig.formal_param_types.is_empty() {
            sig.formal_param_types = reg.formal_param_types.clone();
        }
        if sig.forwarding_borrow_params.is_none() && reg.forwarding_borrow_params.is_some() {
            sig.forwarding_borrow_params = reg.forwarding_borrow_params.clone();
        }
    }


    /// Inner type for a codegen-confirmed shared-ref formal. WJ `string` demotes
    /// to Rust `&str` (`Reference(Custom("str"))`), not `Reference(String)`.
    fn demoted_shared_ref_inner_type(param_ty: &Type) -> Type {
        if crate::codegen::rust::types::is_windjammer_text_type(param_ty)
            && !matches!(param_ty, Type::Reference(_) | Type::MutableReference(_))
        {
            Type::Custom("str".into())
        } else {
            param_ty.clone()
        }
    }


    /// Align method registry with emitted Rust formals (`&Key`, `&str`, etc.) so later
    /// call sites in the same crate see converged borrow signatures.
    pub(in crate::codegen::rust) fn refresh_method_registry_from_emitted_formals(
        &mut self,
        func: &FunctionDecl<'ast>,
        emitted_param_strings: &[String],
    ) {
        let Some(impl_type) = self.current_struct_name.clone() else {
            return;
        };
        let qualified = format!("{impl_type}::{}", func.name);

        let emitted_formal_is_shared_ref = |emitted: &str| -> bool {
            (emitted.contains(": &")
                || emitted.contains(": &'a ")
                || emitted.starts_with('&') && !emitted.starts_with("&mut "))
                && !emitted.contains(": &mut ")
                && !emitted.contains(": &'a mut ")
                && !emitted.starts_with("&mut ")
                && !emitted.starts_with("&'a mut ")
        };

        let string_ref_flags: Vec<bool> = func
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| {
                self.param_passed_to_slice_search_string_elem(func.body.as_slice(), &p.name, func)
                    || (self.emitted_rust_ref_formals.contains(&p.name)
                        && !self.str_ref_optimized_params.contains(&p.name))
            })
            .collect();

        if let Some(methods) = self.method_signatures_by_type.get_mut(&impl_type) {
            if let Some(sig) = methods.get_mut(func.name.as_str()) {
                let mut param_idx = 0;
                let mut emitted_idx = crate::codegen::rust::function_self_helpers::first_declared_formal_index(func, emitted_param_strings);
                for param in &func.parameters {
                    if param.name == "self" {
                        if emitted_idx < emitted_param_strings.len() {
                            emitted_idx += 1;
                        }
                        continue;
                    }
                    if param_idx >= sig.param_types.len() {
                        break;
                    }
                    let emitted_shared = emitted_param_strings
                        .get(emitted_idx)
                        .is_some_and(|s| emitted_formal_is_shared_ref(s));
                    if self.inferred_mut_borrowed_params.contains(&param.name) {
                        if !matches!(sig.param_types[param_idx], Type::MutableReference(_)) {
                            sig.param_types[param_idx] =
                                Type::MutableReference(Box::new(param.type_.clone()));
                        }
                        if param_idx < sig.param_ownership.len() {
                            sig.param_ownership[param_idx] =
                                crate::analyzer::OwnershipMode::MutBorrowed;
                        }
                    } else if emitted_shared {
                        // Emitted `password: &str` is the contract. A stale
                        // `emitted_rust_ref_formals` entry must not mark an owned
                        // Copy formal (`id: NodeId`) as borrowed.
                        self.emitted_rust_ref_formals.insert(param.name.clone());
                        let inner = Self::demoted_shared_ref_inner_type(&param.type_);
                        if !matches!(&sig.param_types[param_idx], Type::Reference(_))
                            || (crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                                && !matches!(
                                    &sig.param_types[param_idx],
                                    Type::Reference(inner)
                                        if matches!(&**inner, Type::Custom(n) if n == "str")
                                ))
                        {
                            sig.param_types[param_idx] = Type::Reference(Box::new(inner));
                        }
                        if param_idx < sig.param_ownership.len() {
                            sig.param_ownership[param_idx] =
                                crate::analyzer::OwnershipMode::Borrowed;
                        }
                    } else {
                        // Emitted owned Rust formal (Copy aggregates included). Analyzer
                        // ownership may still be Borrowed from field reads (regression-060
                        // `other: Lsn`). Drop a stale shared-ref mark and align the
                        // registry to owned so call sites do not prefix `&`.
                        self.emitted_rust_ref_formals.remove(&param.name);
                        if matches!(sig.param_types[param_idx], Type::Reference(_)) {
                            sig.param_types[param_idx] = param.type_.clone();
                        }
                        if param_idx < sig.formal_param_types.len()
                            && matches!(
                                sig.formal_param_types[param_idx],
                                Type::Reference(_) | Type::MutableReference(_)
                            )
                        {
                            sig.formal_param_types[param_idx] = param.type_.clone();
                        } else if sig.formal_param_types.len() <= param_idx {
                            sig.formal_param_types.push(param.type_.clone());
                        }
                        if param_idx < sig.param_ownership.len() {
                            sig.param_ownership[param_idx] = crate::analyzer::OwnershipMode::Owned;
                        }
                    }
                    param_idx += 1;
                    if emitted_idx < emitted_param_strings.len() {
                        emitted_idx += 1;
                    }
                }

                let mut ms_emitted = vec![false; sig.param_types.len()];
                let mut user_param_idx = 0;
                let mut emitted_idx = crate::codegen::rust::function_self_helpers::first_declared_formal_index(func, emitted_param_strings);
                for param in &func.parameters {
                    if param.name == "self" {
                        if emitted_idx < emitted_param_strings.len() {
                            emitted_idx += 1;
                        }
                        continue;
                    }
                    // MethodSignature param vectors exclude `self` — index by user param only.
                    if user_param_idx < ms_emitted.len() {
                        // Shared `&T` only; `&mut T` is tracked via param_ownership MutBorrowed
                        // and `function_emitted_mut_arg_indices`.
                        // P3.637: also trust the emitted formal string (`password: &str`).
                        let from_string = emitted_param_strings
                            .get(emitted_idx)
                            .is_some_and(|s| emitted_formal_is_shared_ref(s));
                        ms_emitted[user_param_idx] =
                            from_string && !self.inferred_mut_borrowed_params.contains(&param.name);
                    }
                    user_param_idx += 1;
                    if emitted_idx < emitted_param_strings.len() {
                        emitted_idx += 1;
                    }
                }
                sig.emitted_rust_ref_params = Some(ms_emitted);
                sig.string_ref_string_formal_params = Some(string_ref_flags);
            }
        }

        let base_sig = self
            .method_signatures_by_type
            .get(&impl_type)
            .and_then(|methods| methods.get(func.name.as_str()))
            .map(|sig| sig.to_function_signature());
        let mut updated = self
            .signature_registry
            .get_signature(&qualified)
            .cloned()
            .or_else(|| base_sig.clone())
            .unwrap_or_else(|| {
                let mut fs = crate::analyzer::FunctionSignature::default();
                fs.name = qualified.clone();
                fs.has_self_receiver = func.parameters.iter().any(|p| p.name == "self");
                fs
            });
        if let Some(ref ms) = base_sig {
            // `base_sig` is already `to_function_signature()` — index 0 is the self slot when
            // `has_self_receiver`. Replace param vectors from the MethodSignature conversion so
            // stale longer tails (P3.647c Self+N duplicated) cannot survive multipass refresh.
            // Preserve self ownership: `to_function_signature` may default MutBorrowed.
            let preserved_self_own = if updated.has_self_receiver {
                updated.param_ownership.first().copied()
            } else {
                None
            };
            updated.param_types = ms.param_types.clone();
            updated.formal_param_types = ms.formal_param_types.clone();
            updated.param_ownership = ms.param_ownership.clone();
            if let Some(own) = preserved_self_own {
                if let Some(slot) = updated.param_ownership.first_mut() {
                    *slot = own;
                }
            }
            if ms.forwarding_borrow_params.is_some() {
                updated.forwarding_borrow_params = ms.forwarding_borrow_params.clone();
            }
        } else {
            // No MethodSignature (register_impl early-return). Sync in place onto any
            // existing Self-aligned registry entry — never append user params again
            // (P3.647c: BlendTree::evaluate_node Self+4 → Self+8).
            if updated.has_self_receiver && updated.param_types.is_empty() {
                updated.param_types.push(Type::Custom("Self".to_string()));
                updated
                    .formal_param_types
                    .push(Type::Custom("Self".to_string()));
                updated
                    .param_ownership
                    .push(crate::analyzer::OwnershipMode::Borrowed);
            }
            let mut user_param_idx = 0;
            for param in &func.parameters {
                if param.name == "self" {
                    continue;
                }
                let reg_idx = if updated.has_self_receiver {
                    user_param_idx + 1
                } else {
                    user_param_idx
                };
                let ty = if self.emitted_rust_ref_formals.contains(&param.name) {
                    Type::Reference(Box::new(Self::demoted_shared_ref_inner_type(&param.type_)))
                } else {
                    param.type_.clone()
                };
                let own = if self.inferred_mut_borrowed_params.contains(&param.name) {
                    crate::analyzer::OwnershipMode::MutBorrowed
                } else if self.emitted_rust_ref_formals.contains(&param.name) {
                    crate::analyzer::OwnershipMode::Borrowed
                } else {
                    crate::analyzer::OwnershipMode::Owned
                };
                if reg_idx < updated.param_types.len() {
                    updated.param_types[reg_idx] = ty;
                    if reg_idx < updated.param_ownership.len() {
                        updated.param_ownership[reg_idx] = own;
                    } else {
                        updated.param_ownership.push(own);
                    }
                    if reg_idx < updated.formal_param_types.len() {
                        updated.formal_param_types[reg_idx] = param.type_.clone();
                    } else {
                        while updated.formal_param_types.len() <= reg_idx {
                            updated.formal_param_types.push(param.type_.clone());
                        }
                    }
                } else if reg_idx == updated.param_types.len() {
                    updated.param_types.push(ty);
                    updated.param_ownership.push(own);
                    while updated.formal_param_types.len() < updated.param_types.len() {
                        updated.formal_param_types.push(param.type_.clone());
                    }
                }
                user_param_idx += 1;
            }
        }
        // Drop duplicated tails from a prior buggy append (P3.647c).
        // Self-aligned length: user params + optional Self. Implicit `self` (not in
        // `func.parameters`) still requires the Self slot — truncating to
        // `func.parameters.len()` dropped item_id's emitted-ref flag and left
        // `has_item(item_id: String)` instead of `&str` (passthrough RED).
        let user_param_count = func.parameters.iter().filter(|p| p.name != "self").count();
        let ast_has_self = func.parameters.iter().any(|p| p.name == "self");
        let expected_param_len = if updated.has_self_receiver {
            user_param_count + 1
        } else {
            user_param_count
        };
        // Implicit self: MethodSignature / registry may be Self-free while
        // `has_self_receiver` is true — insert the Self slot before indexing +1.
        if updated.has_self_receiver
            && !ast_has_self
            && updated.param_types.len() == user_param_count
        {
            updated
                .param_types
                .insert(0, Type::Custom("Self".to_string()));
            updated
                .formal_param_types
                .insert(0, Type::Custom("Self".to_string()));
            updated
                .param_ownership
                .insert(0, crate::analyzer::OwnershipMode::Borrowed);
            if let Some(ref mut fwd) = updated.forwarding_borrow_params {
                if fwd.len() == user_param_count {
                    fwd.insert(0, false);
                }
            }
        }
        if updated.param_types.len() > expected_param_len {
            updated.param_types.truncate(expected_param_len);
        }
        if updated.param_ownership.len() > expected_param_len {
            updated.param_ownership.truncate(expected_param_len);
        }
        if updated.formal_param_types.len() > expected_param_len {
            updated.formal_param_types.truncate(expected_param_len);
        }
        if let Some(ref mut fwd) = updated.forwarding_borrow_params {
            if fwd.len() > expected_param_len {
                fwd.truncate(expected_param_len);
            }
        }
        let mut emitted = vec![false; expected_param_len.max(updated.param_ownership.len())];
        if emitted.len() < expected_param_len {
            emitted.resize(expected_param_len, false);
        }
        let mut user_param_idx = 0;
        let mut emitted_idx = 0;
        // Emitted formals always include `&self` / `&mut self` first when the method
        // has a receiver — even if the WJ AST omitted explicit `self`.
        if updated.has_self_receiver
            && !ast_has_self
            && emitted_param_strings.first().is_some_and(|s| {
                s.starts_with("&self")
                    || s.starts_with("&mut self")
                    || s.starts_with("&'a self")
                    || s.starts_with("&'a mut self")
                    || s == "self"
                    || s.starts_with("mut self")
            })
        {
            emitted_idx = 1;
        }
        for param in &func.parameters {
            if param.name == "self" {
                if emitted_idx < emitted_param_strings.len() {
                    emitted_idx += 1;
                }
                continue;
            }
            let reg_idx = if updated.has_self_receiver {
                user_param_idx + 1
            } else {
                user_param_idx
            };
            if reg_idx < emitted.len() {
                // Align with `MethodSignature::emitted_rust_ref_params` (ms_emitted above):
                // codegen-confirmed shared-ref via set *or* emitted formal string (P3.637).
                // Trait-impl bare `string` formals always emit `String` (match the trait);
                // discard-only analysis must not claim shared-ref (P3.308 → `&_temp0`).
                let trait_keeps_owned_string = self.in_trait_impl
                    && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                    && !matches!(
                        &param.type_,
                        crate::parser::Type::Reference(_)
                            | crate::parser::Type::MutableReference(_)
                    );
                let from_string = emitted_param_strings
                    .get(emitted_idx)
                    .is_some_and(|s| emitted_formal_is_shared_ref(s));
                let emits_shared_ref = !trait_keeps_owned_string
                    && (from_string || self.emitted_rust_ref_formals.contains(&param.name))
                    && !self.inferred_mut_borrowed_params.contains(&param.name);
                emitted[reg_idx] = emits_shared_ref;
            }
            user_param_idx += 1;
            if emitted_idx < emitted_param_strings.len() {
                emitted_idx += 1;
            }
        }
        updated.emitted_rust_ref_params = Some(emitted);
        // Align self ownership with what we actually emitted (`&self` / `&mut self` / owned).
        if updated.has_self_receiver {
            if updated.param_ownership.is_empty() {
                updated
                    .param_ownership
                    .push(crate::analyzer::OwnershipMode::Borrowed);
            }
            updated.param_ownership[0] = if self.inferred_mut_borrowed_params.contains("self") {
                crate::analyzer::OwnershipMode::MutBorrowed
            } else if self.inferred_borrowed_params.contains("self") {
                crate::analyzer::OwnershipMode::Borrowed
            } else {
                crate::analyzer::OwnershipMode::Owned
            };
        }
        self.signature_registry
            .add_function(qualified.clone(), updated);

        // Record `&mut` user-arg slots so later files' call sites can auto-borrow
        // (`Ability::activate(player: &mut PlayerState)` → `&mut self.player`).
        // Only trust formals that actually emitted `: &mut T` — analyzer MutBorrowed on
        // owned `mut deps: AppDeps` must not poison cross-module call sites.
        // Always replace (including clear): a prior preregister/multipass may have
        // recorded stale mut slots that this emission corrected to owned
        // (`set_camera(camera: CameraData)` after a false MutBorrowed pass).
        let mut mut_arg_indices = std::collections::HashSet::new();
        mut_arg_indices.extend(self.current_fn_emitted_mut_arg_indices.iter().copied());
        if mut_arg_indices.is_empty() {
            self.function_emitted_mut_arg_indices.remove(&qualified);
        } else {
            self.function_emitted_mut_arg_indices
                .insert(qualified, mut_arg_indices);
        }
    }


    /// Align free-function registry entries with emitted Rust formals so cross-file call
    /// sites see converged borrow signatures (e.g. `add_items(items: &mut Vec<i32>)`).
    pub(in crate::codegen::rust) fn refresh_free_function_registry_from_emitted_formals(
        &mut self,
        func: &FunctionDecl<'ast>,
        emitted_param_strings: &[String],
    ) {
        if self.current_struct_name.is_some() {
            return;
        }

        // An inline-module function's identity is its module path (C3); its bare key belongs to
        // whichever homonym registered last and must not take this function's formals.
        let mut keys = if self.current_module_path.is_empty() {
            vec![func.name.clone()]
        } else {
            vec![format!("{}::{}", self.current_module_path.join("::"), func.name)]
        };
        if let Some(stem) = self.current_wj_file.file_stem().filter(|_| self.current_module_path.is_empty()) {
            let stem = stem.to_string_lossy();
            if !stem.is_empty() {
                keys.push(format!("{stem}::{}", func.name));
            }
        }

        keys.sort();
        keys.dedup();

        for key in keys {
            // The bare key may hold a *method's* signature (same name, Self receiver). A free
            // function must never inherit it: its formals would be shifted by the Self slot.
            let func_has_self = func.parameters.iter().any(|p| p.name == "self");
            let mut updated = if let Some(existing) = self
                .signature_registry
                .get_signature(&key)
                .filter(|existing| existing.has_self_receiver == func_has_self)
                .cloned()
            {
                existing
            } else {
                {
                    let mut sig = crate::analyzer::FunctionSignature {
                        name: key.clone(),
                        param_types: func
                            .parameters
                            .iter()
                            .filter(|p| p.name != "self")
                            .map(|p| p.type_.clone())
                            .collect(),
                        formal_param_types: func
                            .parameters
                            .iter()
                            .filter(|p| p.name != "self")
                            .map(|p| p.type_.clone())
                            .collect(),
                        param_ownership: func
                            .parameters
                            .iter()
                            .filter(|p| p.name != "self")
                            .map(|_| crate::analyzer::OwnershipMode::Owned)
                            .collect(),
                        return_type: func.return_type.clone(),
                        ..Default::default()
                    };
                    if func.parameters.iter().any(|p| p.name == "self") {
                        sig.has_self_receiver = true;
                        sig.param_types.insert(0, Type::Custom("Self".to_string()));
                        sig.formal_param_types
                            .insert(0, Type::Custom("Self".to_string()));
                        sig.param_ownership
                            .insert(0, crate::analyzer::OwnershipMode::Borrowed);
                    }
                    sig
                }
            };
            self.sync_registry_signature_from_emitted_formals(
                func,
                &mut updated,
                emitted_param_strings,
            );
            let mut forwarding_borrow_params: Vec<bool> = func
                .parameters
                .iter()
                .filter(|p| p.name != "self")
                .map(|p| {
                    self.param_only_used_as_call_argument(func.body.as_slice(), &p.name, func)
                        && self.param_passed_to_borrowing_callee(
                            func.body.as_slice(),
                            &p.name,
                            func,
                        )
                })
                .collect();
            // Self-align: implicit/explicit receiver methods store Self at index 0.
            if updated.has_self_receiver {
                forwarding_borrow_params.insert(0, false);
            }
            if forwarding_borrow_params.iter().any(|&b| b) {
                updated.forwarding_borrow_params = Some(forwarding_borrow_params);
            }
            self.signature_registry.add_function(key.clone(), updated);
            // Rebuild mut-arg indices from this emission only — do not retain stale
            // `&mut` slots from a prior multipass when the formal is now owned.
            let mut mut_arg_indices = std::collections::HashSet::new();
            mut_arg_indices.extend(self.current_fn_emitted_mut_arg_indices.iter().copied());
            for (idx, param_str) in emitted_param_strings.iter().enumerate() {
                if (param_str.contains(": &mut ")
                    || param_str.contains(": &'a mut ")
                    || param_str.starts_with("&mut self")
                    || param_str.starts_with("&'a mut self"))
                    && param_str != "&mut self"
                    && param_str != "&'a mut self"
                {
                    let user_idx = if emitted_param_strings.first().is_some_and(|s| {
                        s.starts_with("&self")
                            || s.starts_with("&mut self")
                            || s.starts_with("mut self")
                            || s == "self"
                    }) {
                        idx.saturating_sub(1)
                    } else {
                        idx
                    };
                    if user_idx < func.parameters.len() {
                        mut_arg_indices.insert(user_idx);
                    }
                }
            }
            if mut_arg_indices.is_empty() {
                self.function_emitted_mut_arg_indices.remove(&key);
            } else {
                self.function_emitted_mut_arg_indices
                    .insert(key.clone(), mut_arg_indices);
            }
        }
    }


    fn sync_registry_signature_from_emitted_formals(
        &self,
        func: &FunctionDecl<'ast>,
        updated: &mut crate::analyzer::FunctionSignature,
        emitted_param_strings: &[String],
    ) {
        let mut user_param_idx = 0;
        let mut emitted_idx = crate::codegen::rust::function_self_helpers::first_declared_formal_index(func, emitted_param_strings);
        for param in &func.parameters {
            if param.name == "self" {
                if emitted_idx < emitted_param_strings.len() {
                    emitted_idx += 1;
                }
                continue;
            }
            let reg_idx = if updated.has_self_receiver {
                user_param_idx + 1
            } else {
                user_param_idx
            };
            if reg_idx >= updated.param_types.len() {
                break;
            }
            let emitted_shared = emitted_param_strings.get(emitted_idx).is_some_and(|s| {
                (s.contains(": &")
                    || s.contains(": &'a ")
                    || s.starts_with("&self")
                    || s.starts_with("&'a self"))
                    && !s.contains(": &mut ")
                    && !s.contains(": &'a mut ")
                    && !s.starts_with("&mut self")
                    && !s.starts_with("&'a mut self")
            });
            let emitted_mut = emitted_param_strings.get(emitted_idx).is_some_and(|s| {
                s.contains(": &mut ") || s.contains(": &'a mut ") || s.starts_with("&mut self")
            });
            if emitted_idx < emitted_param_strings.len() {
                emitted_idx += 1;
            }
            // Prefer the emitted formal string over stale inference:
            // `&T` beats MutBorrowed inference; `&mut T` beats shared-ref bookkeeping
            // (`emitted_rust_ref_formals` includes both `&` and `&mut` formals).
            // Stale `emitted_rust_ref_formals` alone must NOT force Borrowed when the
            // emitted string is bare owned (`policy: Policy` after field-extract keep-owned).
            if emitted_mut {
                if !matches!(updated.param_types[reg_idx], Type::MutableReference(_)) {
                    updated.param_types[reg_idx] =
                        Type::MutableReference(Box::new(param.type_.clone()));
                }
                if reg_idx < updated.param_ownership.len() {
                    updated.param_ownership[reg_idx] = crate::analyzer::OwnershipMode::MutBorrowed;
                }
                while updated.formal_param_types.len() <= reg_idx {
                    updated.formal_param_types.push(param.type_.clone());
                }
                if reg_idx < updated.formal_param_types.len() {
                    updated.formal_param_types[reg_idx] =
                        Type::MutableReference(Box::new(param.type_.clone()));
                }
            } else if emitted_shared {
                let emitted_formal = emitted_param_strings
                    .get(emitted_idx.saturating_sub(1))
                    .map(|s| s.as_str())
                    .unwrap_or("");
                let shared_ty =
                    if crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                        && (emitted_formal.contains(": &str")
                            || emitted_formal.contains(": &'a str")
                            || emitted_formal.ends_with(": &str"))
                    {
                        // Emit `&str` in the registry (not `Reference(string)`) so call-site
                        // text finalize recognizes the formal (regression-049 replay_to_lsn).
                        Type::Reference(Box::new(Type::Custom("str".into())))
                    } else if crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
                        // `&String` (Phase 2 Vec::contains / @string_ref) — not bare `string`.
                        Type::Reference(Box::new(Type::String))
                    } else {
                        Type::Reference(Box::new(param.type_.clone()))
                    };
                // Always sync text shared-ref kind (&str vs &String) from the emitted formal.
                if crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                    || !matches!(updated.param_types[reg_idx], Type::Reference(_))
                {
                    updated.param_types[reg_idx] = shared_ty.clone();
                }
                if reg_idx < updated.param_ownership.len() {
                    updated.param_ownership[reg_idx] = crate::analyzer::OwnershipMode::Borrowed;
                }
                while updated.formal_param_types.len() <= reg_idx {
                    updated.formal_param_types.push(param.type_.clone());
                }
                if reg_idx < updated.formal_param_types.len() {
                    updated.formal_param_types[reg_idx] = shared_ty;
                }
            } else if self.inferred_mut_borrowed_params.contains(&param.name)
                && self.emitted_rust_ref_formals.contains(&param.name)
                && emitted_param_strings
                    .get(emitted_idx.saturating_sub(1))
                    .is_some_and(|s| s.contains(": &mut ") || s.contains(": &'a mut "))
            {
                // Only keep MutBorrowed registry metadata when the emitted formal is `&mut T`.
                // Owned Copy aggregates (`mut deps: AppDeps`) clear inferred_mut before sync;
                // if metadata is stale, do not re-promote to MutableReference.
                if !matches!(updated.param_types[reg_idx], Type::MutableReference(_)) {
                    updated.param_types[reg_idx] =
                        Type::MutableReference(Box::new(param.type_.clone()));
                }
                if reg_idx < updated.param_ownership.len() {
                    updated.param_ownership[reg_idx] = crate::analyzer::OwnershipMode::MutBorrowed;
                }
            } else {
                // Bare owned emission wins over analyzer Borrowed / stale
                // `emitted_rust_ref_formals` from field-proj that later keep-owned.
                updated.param_types[reg_idx] = param.type_.clone();
                if reg_idx < updated.param_ownership.len() {
                    updated.param_ownership[reg_idx] = crate::analyzer::OwnershipMode::Owned;
                }
                while updated.formal_param_types.len() <= reg_idx {
                    updated.formal_param_types.push(param.type_.clone());
                }
                if reg_idx < updated.formal_param_types.len() {
                    updated.formal_param_types[reg_idx] = param.type_.clone();
                }
            }
            user_param_idx += 1;
        }

        let mut emitted = vec![false; updated.param_ownership.len()];
        let mut user_param_idx = 0;
        let mut emitted_idx = crate::codegen::rust::function_self_helpers::first_declared_formal_index(func, emitted_param_strings);
        for param in &func.parameters {
            if param.name == "self" {
                if emitted_idx < emitted_param_strings.len() {
                    emitted_idx += 1;
                }
                continue;
            }
            let reg_idx = if updated.has_self_receiver {
                user_param_idx + 1
            } else {
                user_param_idx
            };
            if reg_idx < emitted.len() {
                let emitted_shared = emitted_param_strings.get(emitted_idx).is_some_and(|s| {
                    (s.contains(": &")
                        || s.contains(": &'a ")
                        || s.starts_with("&self")
                        || s.starts_with("&'a self"))
                        && !s.contains(": &mut ")
                        && !s.contains(": &'a mut ")
                        && !s.starts_with("&mut self")
                        && !s.starts_with("&'a mut self")
                });
                // Trust the emitted formal string. Stale `emitted_rust_ref_formals` /
                // `str_ref_optimized` must not mark shared-ref when the string is owned
                // (`policy: Policy` after field-extract keep-owned → recursive `&policy`).
                emitted[reg_idx] = emitted_shared;
            }
            if emitted_idx < emitted_param_strings.len() {
                emitted_idx += 1;
            }
            user_param_idx += 1;
        }
        updated.emitted_rust_ref_params = Some(emitted);

        // Record `&String` formals (`@string_ref` / Phase-2 Vec::contains) separately from `&str`.
        let mut string_ref_flags = vec![false; updated.param_ownership.len()];
        let mut user_param_idx = 0;
        let mut emitted_idx = crate::codegen::rust::function_self_helpers::first_declared_formal_index(func, emitted_param_strings);
        for param in &func.parameters {
            if param.name == "self" {
                if emitted_idx < emitted_param_strings.len() {
                    emitted_idx += 1;
                }
                continue;
            }
            let reg_idx = if updated.has_self_receiver {
                user_param_idx + 1
            } else {
                user_param_idx
            };
            if reg_idx < string_ref_flags.len() {
                let emitted_formal = emitted_param_strings
                    .get(emitted_idx)
                    .map(|s| s.as_str())
                    .unwrap_or("");
                let decorator_string_ref = param.pins_string_ref();
                let emitted_string_ref =
                    emitted_formal.contains(": &String") || emitted_formal.contains(": &'a String");
                string_ref_flags[reg_idx] = decorator_string_ref || emitted_string_ref;
            }
            if emitted_idx < emitted_param_strings.len() {
                emitted_idx += 1;
            }
            user_param_idx += 1;
        }
        updated.string_ref_string_formal_params = Some(string_ref_flags);
    }
}
