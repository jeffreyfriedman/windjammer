//! Whether a binding is already `&T` or `&mut T` in the emitted Rust, and dropping a second `&`.

use super::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Whether a named identifier (from `current_function_params`) already generates
    /// as a Rust reference, accounting for all three ref-tracking systems:
    ///  - `inferred_borrowed_params` (analyzer ownership inference)
    ///  - `str_ref_optimized_params` (Phase 2 string→&str optimization)
    ///  - explicit `Reference`/`MutableReference`/`Custom("str")` AST types
    ///    Strip a leading `&ident` when `ident` already emits as a Rust shared-ref binding.
    ///    Prevents `map.get(&key)` → `&&str` for `key: &str` (Call(FieldAccess) and MethodCall).
    pub(crate) fn strip_stale_amp_on_already_ref_arg(
        &self,
        arg_expr: &Expression<'_>,
        arg_str: &mut String,
    ) {
        let Expression::Identifier { name, .. } = arg_expr else {
            crate::codegen::rust::call_site_borrow::strip_double_ref_on_shared_binding(
                arg_expr, arg_str, false,
            );
            return;
        };
        if self.collection_key_owned_params.contains(name.as_str()) {
            return;
        }
        // `&mut T` formals: peel stacked shared `&` (`take_edges(&csr)` → `&&mut T`).
        if self.identifier_already_mut_ref(name) {
            if arg_str.starts_with('&') && !arg_str.starts_with("&mut ") {
                let base = crate::codegen::rust::expression_utilities::borrow_base_expr(arg_str);
                if base == name.as_str() {
                    *arg_str = name.clone();
                }
            }
            return;
        }
        let text_borrowed_formal = (self.emitted_rust_ref_formals.contains(name.as_str())
            || self.str_ref_optimized_params.contains(name.as_str()))
            && self.inferred_borrowed_params.contains(name.as_str())
            && self.current_function_params.iter().any(|p| {
                p.name == *name && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
            });
        let already = self.emitted_rust_ref_formals.contains(name.as_str())
            || self.str_ref_optimized_params.contains(name.as_str())
            || self.identifier_already_ref(name)
            || text_borrowed_formal;
        crate::codegen::rust::call_site_borrow::strip_double_ref_on_shared_binding(
            arg_expr, arg_str, already,
        );
    }

    pub(crate) fn identifier_already_ref(&self, name: &str) -> bool {
        // `&mut T` is not a shared ref. Callers that mean "any ref" must also check
        // `identifier_already_mut_ref`. Treating mut as shared suppresses `query(&sql)`.
        if self.identifier_already_mut_ref(name) {
            return false;
        }
        // Emitted Rust `&T` formals always generate as references — even for mixed
        // forwarders that keep an owned outer formal elsewhere in the call graph.
        if self.emitted_rust_ref_formals.contains(name) {
            return true;
        }
        // Owned `let` bindings stay values in Rust (`let t = trim(...)` → `String`).
        // Analyzer borrow-flow marks must not make call sites peel `&t` into a move.
        if self.binding_is_owned_local(name) {
            return false;
        }
        if self.str_ref_optimized_params.contains(name)
            && self.current_function_params.iter().any(|p| p.name == name)
        {
            return true;
        }
        if self.current_fn_mixed_forwarder_params.contains(name) {
            return false;
        }
        if self.inferred_borrowed_params.contains(name) {
            // Current fn param with owned emitted formal (e.g. `key: Key`) may appear in
            // inferred_borrowed_params for callee-forward analysis — not a Rust `&` binding.
            if let Some(p) = self.current_function_params.iter().find(|p| p.name == name) {
                if self.str_ref_optimized_params.contains(name)
                    || self.emitted_rust_ref_formals.contains(name)
                {
                    return true;
                }
                // Read-only WJ `string` keys demoted to `&str` / `&String` are already
                // shared refs — do not wait solely on emitted_rust_ref (avoids
                // `map.get(&key)` → `&&str` when the formal is `key: &str`).
                // MutBorrowed text (`sql: &mut String`) is NOT a shared ref — AsRef/&str
                // callees still need `query(&sql)`.
                if crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    && !self.collection_key_owned_params.contains(name)
                {
                    if self.inferred_mut_borrowed_params.contains(name) {
                        return false;
                    }
                    // P3.654–657: borrow-flow inference alone does not demote the
                    // emitted formal (`password: String` forwarding into crypto
                    // `&str`). Those call sites must still auto-borrow. Emit-truth
                    // demotions (`&str` / `emitted_rust_ref_formals`) already
                    // returned true above — do not treat bare WJ `string` as ref.
                    return false;
                }
                return false;
            }
            // Non-param names in borrow-flow analysis are not automatically emitted `&T`.
            // Owned `let` bindings (P3.526) and untyped match arms must not peel `&t`.
            return matches!(self.local_var_types.get(name), Some(Type::Reference(_)))
                || self.borrowed_iterator_vars.contains(name);
        }
        // method_param_ownership is keyed by method name — only honor params for the
        // function currently being codegen'd (not sibling methods with the same param name).
        if self.current_function_params.iter().any(|p| p.name == name) {
            if let Some(fn_name) = self.current_function_name.as_deref() {
                if let Some(pairs) = self.method_param_ownership.get(fn_name) {
                    if pairs.iter().any(|(n, o)| {
                        n == name
                            && matches!(
                                o,
                                crate::analyzer::OwnershipMode::Borrowed
                                    | crate::analyzer::OwnershipMode::MutBorrowed
                            )
                    }) {
                        // Owned emitted formal beats stale analyzer borrow metadata.
                        return self.emitted_rust_ref_formals.contains(name);
                    }
                }
            }
        }
        if self.borrowed_iterator_vars.contains(name) {
            return true;
        }
        if self.str_ref_optimized_params.contains(name) {
            // Phase-2 `&str` emission: the binding is already a shared ref at call sites.
            // Only treat as owned when an explicit keep-owned mark wins (payload stores).
            if self.collection_key_owned_params.contains(name) {
                return false;
            }
            return true;
        }
        // Preregistered `name: &T` when `emitted_rust_ref_formals` was cleared
        // between sibling prepare and body emit (P3.458 `run(csr: &DenseCsr)`).
        if self.current_fn_emitted_formal_is_shared_ref(name) {
            return true;
        }
        // Explicit `let ri = &i` only — not for-loop `for (pos, _) in &map`
        // pattern bindings (those are also Type::Reference but Copy keys must
        // stay bare `pos` / auto-copy, not `*pos`).
        if self.explicit_ref_let_bindings.contains(name) {
            return true;
        }
        // Analyzer `Type::Reference` / `OwnershipHint::Ref` is not emit-truth for
        // formals. Source `&T` formals are already covered above. Emitted-owned
        // Custom (`col: CatalogColumnBinding`) must stay owned at call sites —
        // last-use into `Vec::push` is a move, not `.clone()`.
        false
    }

    /// Whether an identifier already lowers as a Rust shared-reference binding (`&T`).
    ///
    /// Narrower than [`Self::identifier_already_ref`]: match/`let` bindings may appear in
    /// `inferred_borrowed_params` for callee-flow analysis without being emitted as `&` in Rust.
    /// `let x = …` rebinds the same name as an outer formal with an owned local type.
    pub(crate) fn local_owned_binding_shadows_formal(&self, name: &str) -> bool {
        self.local_var_types
            .get(name)
            .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)))
            && self.current_function_params.iter().any(|p| p.name == name)
    }

    /// Owned `let` binding (including one that shadows a formal). Not an emitted Rust `&T`.
    ///
    /// P3.526: `let t = strings::trim(text)` is `String`. Analyzer borrow-flow may still
    /// put `t` in `inferred_borrowed_params` because later callees take `&str` — that is
    /// not emit-truth. Call sites must pass `&t` into AsRef/`&str`, not peel to a move.
    pub(crate) fn binding_is_owned_local(&self, name: &str) -> bool {
        let owned_local_ty = self
            .local_var_types
            .get(name)
            .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)));
        if !owned_local_ty {
            return false;
        }
        let is_param = self.current_function_params.iter().any(|p| p.name == name);
        !is_param || self.local_owned_binding_shadows_formal(name)
    }

    pub(crate) fn binding_emits_as_rust_shared_ref(&self, name: &str) -> bool {
        // `let password = own(password)` shadows an outer formal — the local is owned.
        if self.local_owned_binding_shadows_formal(name) {
            return false;
        }
        if self.emitted_rust_ref_formals.contains(name) {
            return true;
        }
        if self.str_ref_optimized_params.contains(name) {
            return self.current_function_params.iter().any(|p| p.name == name);
        }
        if self.borrowed_iterator_vars.contains(name) {
            return true;
        }
        self.current_function_params.iter().any(|p| {
            p.name == name
                && (matches!(p.ownership, crate::parser::OwnershipHint::Ref)
                    || matches!(&p.type_, Type::Reference(_)))
        })
    }

    /// Whether a named identifier already generates as `&mut T` in Rust (explicit or inferred).
    pub(crate) fn identifier_already_mut_ref(&self, name: &str) -> bool {
        if self.inferred_mut_borrowed_params.contains(name) {
            return true;
        }
        if self.current_function_params.iter().any(|p| p.name == name) {
            let user_idx = self
                .current_function_params
                .iter()
                .filter(|p| p.name != "self")
                .position(|p| p.name == name);
            if user_idx.is_some_and(|idx| self.current_fn_emitted_mut_arg_indices.contains(&idx)) {
                return true;
            }
        }
        self.current_function_params
            .iter()
            .any(|p| p.name == name && matches!(&p.type_, Type::MutableReference(_)))
    }

    /// Whether `name` already codegen's as any Rust reference binding (`&T` or `&mut T`).
    ///
    /// Use at call sites when deciding whether to prefix `&` / `&mut`: existing refs
    /// reborrow/coerce (e.g. `&mut DenseCsr` → `&DenseCsr`) and must not get `&` stacked.
    pub(crate) fn identifier_binding_already_rust_ref(&self, name: &str) -> bool {
        if self.binding_is_owned_local(name) {
            return false;
        }
        self.identifier_already_mut_ref(name)
            || self.identifier_already_ref(name)
            || self.emitted_rust_ref_formals.contains(name)
            || self.binding_emits_as_rust_shared_ref(name)
            || self.current_fn_emitted_formal_is_shared_ref(name)
    }

    /// True when the function currently being emitted wrote `name: &T` (not `&mut T`).
    ///
    /// Uses preregistered formal strings when `emitted_rust_ref_formals` was cleared
    /// between sibling prepare and body emit (same-file `run(csr: &DenseCsr)`).
    pub(crate) fn current_fn_emitted_formal_is_shared_ref(&self, name: &str) -> bool {
        !self.identifier_already_mut_ref(name) && self.caller_formal_emitted_shared_ref(name)
    }

    /// Peel spurious leading `&` when a binding is already emitted as `&T` / `&mut T` and the
    /// callee slot is not owned (signature-driven; avoids `&&mut` / redundant `&csr`).
    pub(crate) fn peel_stacked_amp_on_emitted_ref_binding(
        &self,
        coerced: &mut String,
        arg_expr: &crate::parser::Expression<'ast>,
        sig: Option<&crate::analyzer::FunctionSignature>,
        arg_index: usize,
        require_leading_amp: bool,
    ) {
        let crate::parser::Expression::Identifier { name, .. } = arg_expr else {
            return;
        };
        if !self.identifier_binding_already_rust_ref(name) {
            return;
        }
        if require_leading_amp && !coerced.starts_with('&') {
            return;
        }
        let owned_slot = sig.is_some_and(|sig| {
            let pidx = sig.arg_param_index(arg_index);
            crate::ir::signature_bridge::call_site_expects_owned_pass(sig, pidx)
                || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx)
        });
        if sig.is_none() || !owned_slot {
            *coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced).to_string();
        }
    }
}
