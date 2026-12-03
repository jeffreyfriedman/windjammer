//! Trait receiver ownership: merging impls, default trait method analysis, and hint conversion.

use crate::parser::*;

use super::{AnalyzedFunction, Analyzer, OwnershipHint, OwnershipMode, SignatureRegistry};

impl<'ast> Analyzer<'ast> {
    /// Infer `&self` vs `&mut self` for trait methods from body analysis only.
    /// No name-based heuristics — mutation, mutating self calls, and impl merging decide.
    pub(super) fn infer_trait_self_receiver_from_body(
        &self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
    ) -> OwnershipMode {
        if self.function_modifies_self_fields_with_registry(func, Some(registry)) {
            return OwnershipMode::MutBorrowed;
        }
        let mut visited = std::collections::HashSet::new();
        if self.function_calls_mutating_self_methods_with_registry(
            func,
            Some(registry),
            &mut visited,
        ) {
            return OwnershipMode::MutBorrowed;
        }
        OwnershipMode::Borrowed
    }

    /// Trait receiver when `self` is omitted or inferred (not explicit `&self` / `&mut self`).
    /// Abstract methods (empty body): void → `&mut self`, value-returning → `&self`.
    /// Methods with bodies: analyze usage; consuming `-> Self` builders use owned `self`.
    fn infer_trait_self_receiver(
        &self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
        trait_method_returns_self: bool,
    ) -> OwnershipMode {
        if trait_method_returns_self && self.function_returns_self(func) {
            return OwnershipMode::Owned;
        }
        if func.body.is_empty() {
            // Abstract trait methods: safe object-safe default is &self.
            // Impl merging upgrades to &mut self when any impl body mutates.
            return OwnershipMode::Borrowed;
        }
        self.infer_trait_self_receiver_from_body(func, registry)
    }

    /// Upgrade stored trait method receiver when an impl body needs a stronger borrow.
    pub(super) fn upgrade_trait_method_self_receiver(
        &mut self,
        trait_name: &str,
        trait_key: &str,
        method_name: &str,
        receiver: OwnershipMode,
    ) {
        for key in [trait_name, trait_key] {
            if let Some(methods) = self.analyzed_trait_methods.get_mut(key) {
                if let Some(method) = methods.get_mut(method_name) {
                    method
                        .inferred_ownership
                        .insert("self".to_string(), receiver);
                }
            }
        }
    }

    /// OWN-MUT-ASSIGN through a trait (SPEC-OWN-004): a trait method has no body of its own, so a by-value
    /// parameter that an impl body mutates in place makes the trait's formal (and so every impl's and every
    /// caller's) a mutable borrow, and the caller sees the change. A parameter declared `mut` stays the callee's
    /// own copy (SPEC-OWN-008). Monotone: returns whether a formal was raised, so the passes run again.
    pub(super) fn raise_trait_params_mutated_by_impls(&mut self, program: &Program<'ast>, registry: &SignatureRegistry) -> bool {
        let by_value = |p: &Parameter<'_>| {
            p.name != "self" && !p.is_mutable && matches!(p.ownership, OwnershipHint::Inferred)
                && !matches!(p.type_, Type::Reference(_) | Type::MutableReference(_))
        };
        let mut raised = Vec::new();
        for item in &program.items {
            let Item::Impl { block, .. } = item else { continue };
            let Some(trait_name) = block.trait_name.as_deref() else { continue };
            let key = trait_name.rsplit("::").next().unwrap_or(trait_name);
            let Some(methods) = self.analyzed_trait_methods.get(trait_name).or_else(|| self.analyzed_trait_methods.get(key)) else { continue };
            for func in &block.functions {
                let Some(trait_fn) = methods.get(&func.name) else { continue };
                let trait_params = trait_fn.decl.parameters.iter().filter(|p| p.name != "self");
                for (trait_param, impl_param) in trait_params.zip(func.parameters.iter().filter(|p| p.name != "self")) {
                    if by_value(trait_param)
                        && by_value(impl_param)
                        && trait_fn.inferred_ownership.get(&trait_param.name) != Some(&OwnershipMode::MutBorrowed)
                        && (self.is_mutated_in_place(&impl_param.name, &func.body, registry, Some(&impl_param.type_))
                            || super::written_params::is_shared_scalar_formal(impl_param) && self.is_mutated(&impl_param.name, &func.body, registry, Some(&impl_param.type_)))
                    {
                        raised.push((trait_name.to_string(), key.to_string(), func.name.clone(), trait_param.name.clone()));
                    }
                }
            }
        }
        for (trait_name, key, method, param) in &raised {
            for k in [trait_name, key] {
                if let Some(m) = self.analyzed_trait_methods.get_mut(k).and_then(|ms| ms.get_mut(method)) {
                    m.inferred_ownership.insert(param.clone(), OwnershipMode::MutBorrowed);
                }
            }
        }
        !raised.is_empty()
    }

    /// A formal an impl raised to `&mut` (`raise_trait_params_mutated_by_impls`) stays raised when the trait method
    /// is analyzed again in a later pass.
    pub(super) fn keep_trait_params_raised_by_impls(existing: &AnalyzedFunction<'ast>, analyzed: &mut AnalyzedFunction<'ast>) {
        for (param, mode) in &existing.inferred_ownership {
            if param != "self" && *mode == OwnershipMode::MutBorrowed {
                analyzed.inferred_ownership.insert(param.clone(), *mode);
            }
        }
    }

    /// Helper: Convert OwnershipHint to OwnershipMode
    pub(super) fn convert_ownership_hint_to_mode(
        &self,
        hint: &OwnershipHint,
        param_name: &str,
    ) -> OwnershipMode {
        match hint {
            OwnershipHint::Owned => OwnershipMode::Owned,
            OwnershipHint::Ref => OwnershipMode::Borrowed,
            OwnershipHint::Mut => OwnershipMode::MutBorrowed,
            OwnershipHint::Inferred => {
                // For inferred parameters, default to borrowed for self, owned otherwise
                if param_name == "self" {
                    OwnershipMode::Borrowed
                } else {
                    OwnershipMode::Owned
                }
            }
        }
    }

    /// Plain `string` in a trait item (not `&string`) → owned `String` in generated Rust.
    pub(super) fn trait_param_is_owned_string(ty: &Type) -> bool {
        matches!(ty, Type::String) || matches!(ty, Type::Custom(name) if name == "string")
    }

    /// THE WINDJAMMER WAY: Infer trait method signatures from ALL implementations
    /// If any impl needs &mut self, the trait gets &mut self
    /// The compiler does the work, not the user!
    pub fn infer_trait_signatures_from_impls(
        &mut self,
        program: &Program<'ast>,
        registry: &SignatureRegistry,
    ) -> Result<(), String> {
        use std::collections::HashMap;

        // Step 1: Collect all trait implementations WITH their impl blocks
        // THE WINDJAMMER WAY: We need the impl block for proper ownership analysis
        // Map: trait_name -> Vec<(ImplBlock, functions)>
        let mut trait_impls: std::collections::BTreeMap<String, Vec<crate::parser::ast::ImplBlock>> = std::collections::BTreeMap::new();

        for item in &program.items {
            if let Item::Impl {
                block: impl_block, ..
            } = item
            {
                if let Some(trait_name) = &impl_block.trait_name {
                    trait_impls
                        .entry(trait_name.clone())
                        .or_default()
                        .push(impl_block.clone());
                }
            }
        }

        // Step 2: For each trait, analyze ALL implementations and determine most permissive signature
        for (trait_name, impl_blocks) in trait_impls {
            let trait_methods_opt = self
                .analyzed_trait_methods
                .get(&trait_name)
                .cloned()
                .or_else(|| {
                    trait_name
                        .rfind("::")
                        .map(|i| trait_name[i + 2..].to_string())
                        .and_then(|short| self.analyzed_trait_methods.get(&short).cloned())
                });

            if let Some(trait_methods) = trait_methods_opt {
                let mut updated_methods = HashMap::new();

                for (method_name, mut trait_method_analysis) in trait_methods {
                    // Trait receiver is the contract. When any impl exists in this program, derive
                    // `self` **only** from those impls (merge with max-permissive: &mut beats &).
                    // Trait-only crates: receiver from body analysis (&self default).
                    // Impl blocks in this program merge upward via infer_trait_signatures_from_impls.

                    if !trait_method_analysis
                        .inferred_ownership
                        .contains_key("self")
                    {
                        updated_methods.insert(method_name, trait_method_analysis);
                        continue;
                    }

                    let trait_lookup_key = trait_name
                        .rfind("::")
                        .map(|i| &trait_name[i + 2..])
                        .unwrap_or(trait_name.as_str());

                    let trait_method_returns_self = self
                        .trait_definitions
                        .get(trait_lookup_key)
                        .and_then(|decl| decl.methods.iter().find(|m| m.name == method_name))
                        .is_some_and(|m| {
                            matches!(
                                &m.return_type,
                                Some(Type::Custom(name)) if name == "Self"
                            )
                        });

                    if matches!(
                        trait_method_analysis.inferred_ownership.get("self"),
                        Some(OwnershipMode::Owned)
                    ) && trait_method_returns_self
                    {
                        // Consuming `self` only when return mentions Self (builders/consumers).
                        updated_methods.insert(method_name, trait_method_analysis);
                        continue;
                    }
                    let explicit_mut_self_contract = self
                        .trait_definitions
                        .get(trait_lookup_key)
                        .and_then(|decl| decl.methods.iter().find(|m| m.name == method_name))
                        .and_then(|m| m.parameters.iter().find(|p| p.name == "self"))
                        .is_some_and(|p| matches!(p.ownership, OwnershipHint::Mut));
                    if explicit_mut_self_contract {
                        // Rust std / user wrote `&mut self` on the trait — never refine from impls.
                        // Otherwise `infer_trait_signatures_from_impls` can replace `&mut self` with `&self`
                        // (e.g. `Drop::drop` vs Windjammer `fn drop(self)`), causing E0186/E0053.
                        updated_methods.insert(method_name, trait_method_analysis);
                        continue;
                    }

                    let mut merged_from_impls: Option<OwnershipMode> = None;
                    let mut any_impl_mutates_self_fields = false;

                    for impl_block in &impl_blocks {
                        self.current_impl_functions = Some(Self::merged_impl_methods_for_type(
                            program,
                            &impl_block.type_name,
                        ));
                        let impl_base = impl_block
                            .type_name
                            .split('<')
                            .next()
                            .unwrap_or(impl_block.type_name.as_str())
                            .to_string();
                        self.self_impl_context =
                            Some(super::ImplSelfFieldContext::new(impl_base, program));

                        for func in &impl_block.functions {
                            if func.name == method_name {
                                if self.trait_impl_body_mutates_self_fields(func, registry) {
                                    any_impl_mutates_self_fields = true;
                                }
                                let impl_analysis = self.analyze_function_in_impl(
                                    func, impl_block, program, registry,
                                )?;

                                if let Some(&impl_self_ownership) =
                                    impl_analysis.inferred_ownership.get("self")
                                {
                                    merged_from_impls = Some(match merged_from_impls {
                                        None => impl_self_ownership,
                                        Some(acc) => Self::merge_borrow_trait_receivers(
                                            acc,
                                            impl_self_ownership,
                                        ),
                                    });
                                }
                            }
                        }

                        self.self_impl_context = None;
                        self.current_impl_functions = None;
                    }

                    if let Some(merged_self) = merged_from_impls {
                        let mut final_self = trait_method_analysis
                            .inferred_ownership
                            .get("self")
                            .copied()
                            .map(|existing| {
                                Self::merge_borrow_trait_receivers(existing, merged_self)
                            })
                            .unwrap_or(merged_self);
                        let widen_key = (trait_lookup_key.to_string(), method_name.clone());
                        if any_impl_mutates_self_fields {
                            self.trait_receiver_widened_by_impl.insert(widen_key);
                        } else if matches!(final_self, OwnershipMode::MutBorrowed)
                            && !self.trait_receiver_widened_by_impl.contains(&widen_key)
                        {
                            final_self = OwnershipMode::Borrowed;
                        }
                        trait_method_analysis
                            .inferred_ownership
                            .insert("self".to_string(), final_self);
                    }

                    updated_methods.insert(method_name, trait_method_analysis);
                }

                // Store under the impl's trait name and, when qualified, also under the final segment
                // so `analyzed_trait_methods.get("GameLoop")` and `.get("crate::GameLoop")` stay in sync.
                self.analyzed_trait_methods
                    .insert(trait_name.clone(), updated_methods.clone());
                if let Some(pos) = trait_name.rfind("::") {
                    let short = trait_name[pos + 2..].to_string();
                    if short != trait_name {
                        self.analyzed_trait_methods.insert(short, updated_methods);
                    }
                }
            }
        }

        Ok(())
    }

    pub(super) fn analyze_trait_method(
        &mut self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
        trait_name: Option<&str>,
    ) -> Result<AnalyzedFunction<'ast>, String> {
        // Analyze the function normally first
        let mut analyzed = self.analyze_function(func, registry)?;

        // WINDJAMMER PHILOSOPHY: Ownership is a mechanical detail the compiler handles
        // - User writes trait methods without thinking about ownership
        // - Compiler infers optimal ownership from usage
        // - For explicit `&self` or `&mut self`, preserve them (user explicitly requested)
        // - For `self` (inferred), analyze body/implementations and optimize

        let trait_method_returns_self = trait_name.is_some_and(|t| {
            self.trait_definitions
                .get(t)
                .and_then(|decl| decl.methods.iter().find(|m| m.name == func.name))
                .is_some_and(
                    |m| matches!(&m.return_type, Some(Type::Custom(name)) if name == "Self"),
                )
        });

        for param in &func.parameters {
            if param.name == "self" {
                let self_ownership = match &param.ownership {
                    OwnershipHint::Ref => OwnershipMode::Borrowed,
                    OwnershipHint::Mut => OwnershipMode::MutBorrowed,
                    OwnershipHint::Owned => OwnershipMode::Owned,
                    OwnershipHint::Inferred => {
                        if trait_name.is_some() {
                            self.infer_trait_self_receiver(
                                func,
                                registry,
                                trait_method_returns_self,
                            )
                        } else {
                            self.infer_trait_self_receiver_from_body(func, registry)
                        }
                    }
                };
                analyzed
                    .inferred_ownership
                    .insert("self".to_string(), self_ownership);
            } else {
                // Non-self parameters: preserve explicit, infer otherwise
                let ownership = match &param.ownership {
                    OwnershipHint::Ref => OwnershipMode::Borrowed,
                    OwnershipHint::Mut => OwnershipMode::MutBorrowed,
                    OwnershipHint::Owned | OwnershipHint::Inferred => OwnershipMode::Owned,
                };
                analyzed
                    .inferred_ownership
                    .insert(param.name.clone(), ownership);
            }
        }

        // E0053: Plain `string` in a trait item is owned `String` in generated Rust.
        // `analyze_function` may have marked the param `&str`-optimizable from body inference;
        // trait signatures and matching impls must keep the AST `string` contract.
        for (i, param) in func.parameters.iter().enumerate() {
            if param.name == "self" {
                continue;
            }
            if Self::trait_param_is_owned_string(&param.type_) {
                analyzed
                    .inferred_ownership
                    .insert(param.name.clone(), OwnershipMode::Owned);
                analyzed.str_ref_optimizable_params.remove(&param.name);
                if i < analyzed.inferred_param_types.len() {
                    analyzed.inferred_param_types[i] = param.type_.clone();
                }
            }
        }

        // E0053 FIX: Instance methods without `self` in the signature still need a receiver
        // entry so impl matching and codegen can attach &self or &mut self.
        //
        // WINDJAMMER WAY: Omit `self` in source for every instance method (init, update, render).
        // Receiver strength comes from body analysis and impl merging — never from void-return
        // defaults or method names.
        //
        // Associated functions: no receiver in Rust. Detect from return type
        // (`-> Self` / `-> TraitName`), not factory method names.
        let has_explicit_self = func.parameters.iter().any(|p| p.name == "self");
        let returns_associated_type = matches!(
            &func.return_type,
            Some(Type::Custom(name))
                if name == "Self" || trait_name.is_some_and(|t| t == name.as_str())
        );
        let is_associated_fn = !has_explicit_self && returns_associated_type;
        if !analyzed.inferred_ownership.contains_key("self") && !is_associated_fn {
            let receiver = if trait_name.is_some() {
                self.infer_trait_self_receiver(func, registry, trait_method_returns_self)
            } else {
                self.infer_trait_self_receiver_from_body(func, registry)
            };
            analyzed
                .inferred_ownership
                .insert("self".to_string(), receiver);
        }

        Ok(analyzed)
    }

    /// Merge receiver ownership from impls: strongest wins.
    /// `MutBorrowed` beats `Borrowed`; `Owned` only when **both** sides need consumption.
    /// A single impl that consumes `self` for a void trait method (e.g. calling an owned helper)
    /// must not force the trait to `self` — cap at `&mut self` unless the trait returns `Self`.
    pub(crate) fn merge_borrow_trait_receivers(
        a: OwnershipMode,
        b: OwnershipMode,
    ) -> OwnershipMode {
        use OwnershipMode::*;
        match (a, b) {
            (Owned, Owned) => Owned,
            (MutBorrowed, _) | (_, MutBorrowed) => MutBorrowed,
            (Owned, Borrowed) | (Borrowed, Owned) => MutBorrowed,
            _ => Borrowed,
        }
    }

    /// Whether a trait impl method body directly mutates `self` fields (not callees via registry).
    pub(super) fn trait_impl_body_mutates_self_fields(
        &self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
    ) -> bool {
        let mut visited = std::collections::HashSet::new();
        func.body
            .iter()
            .any(|stmt| self.statement_modifies_self_fields(stmt, Some(registry), &mut visited))
    }
}
