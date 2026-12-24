//! One decision for an owned formal that receives a borrowed element (ADR-0051 D1.3).
//!
//! `pred(e)` where `pred: fn(Item)` is a function-pointer binding and `e` is the element the receiver method hands
//! its closure (`&Item`, `&&Item` for `filter` / `find` over `iter()`, an owned `Item` for `Option<Item>::map`). The
//! decision reads the element's declared type, its reference depth, the fn-pointer's declared parameter type and the
//! Copy / Clone facts of the element. The written closure and the auto-wrap of a bare fn pointer both call it, so the
//! rule has one site.

use crate::parser::Type;

use super::CodeGenerator;

/// Whether a type is `Clone`, read from its declaration. `Unknown` is reported, never assumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::codegen::rust) enum CloneFact {
    Clone,
    NotClone,
    Unknown,
}

impl CloneFact {
    /// A compound type is Clone when every part is: one non-Clone part decides, then one unknown part.
    fn all(facts: impl IntoIterator<Item = CloneFact>) -> CloneFact {
        let mut out = CloneFact::Clone;
        for f in facts {
            match f {
                CloneFact::NotClone => return CloneFact::NotClone,
                CloneFact::Unknown => out = CloneFact::Unknown,
                CloneFact::Clone => {}
            }
        }
        out
    }
}

/// How an argument that reaches an owned formal through `ref_depth` references is realized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::codegen::rust) enum ArgAdapt {
    /// Pass the binding as it is: an owned element moves at its last use, a shared formal takes the reference.
    Move,
    /// Read the value through this many `*`.
    Deref(usize),
    /// Copy the element out of the borrow: `<Item>::clone(e)`, which takes `&&Item` to `&Item` by deref coercion.
    Clone,
    /// Lend the value (`&e`) to a shared formal.
    Lend,
    /// The element must be copied out of a borrow but is not Clone: a Windjammer diagnostic.
    Error,
    /// The element must be copied out of a borrow and its declarations do not say whether it is Clone: a Windjammer
    /// diagnostic, never a guess.
    UnknownClone,
}

/// `elem_ty` is the element's type under its references, `ref_depth` the number of references over it
/// (0 for an owned element, as with `into_iter` or `Option::map`), `formal_ty` the fn-pointer's declared parameter type.
pub(in crate::codegen::rust) fn owned_param_from_borrowed_arg(
    elem_ty: &Type,
    ref_depth: usize,
    formal_ty: &Type,
    is_copy: bool,
    clone: CloneFact,
) -> ArgAdapt {
    let formal_shared = matches!(formal_ty, Type::Reference(_) | Type::MutableReference(_))
        || crate::codegen::rust::types::is_windjammer_text_type(formal_ty);
    if formal_shared {
        // A shared formal takes the element as the adapter gives it; at depth 0 it is lent.
        return if ref_depth == 0 && !crate::codegen::rust::types::is_windjammer_text_type(elem_ty) {
            ArgAdapt::Lend
        } else {
            ArgAdapt::Move
        };
    }
    if ref_depth == 0 {
        return ArgAdapt::Move;
    }
    if is_copy {
        return ArgAdapt::Deref(ref_depth);
    }
    match clone {
        CloneFact::Clone => ArgAdapt::Clone,
        CloneFact::NotClone => ArgAdapt::Error,
        CloneFact::Unknown => ArgAdapt::UnknownClone,
    }
}

/// Standard library types that implement `Clone` exactly when their type arguments do (std's own `impl Clone`).
const STD_CLONE_WHEN_ARGS_ARE: [&str; 10] = [
    "Vec", "VecDeque", "HashMap", "HashSet", "BTreeMap", "BTreeSet", "Box", "List", "Option",
    "Result",
];

impl<'ast> CodeGenerator<'ast> {
    /// Whether a type is `Clone`, by declaration: the derive set the generator emits for a crate struct or enum
    /// (`CloneDecls`, `trait_object_types`), a hand-written `impl Clone`, an alias through its target (ADR-0051 D3),
    /// a generic through its declared bounds, a scanned runtime type through the runtime registry, and std's own impls.
    pub(in crate::codegen::rust) fn type_clone_fact(&self, ty: &Type) -> CloneFact {
        self.clone_fact_at(ty, 0)
    }

    fn clone_fact_at(&self, ty: &Type, depth: usize) -> CloneFact {
        if depth > 16 {
            return CloneFact::Unknown;
        }
        let rec = |t: &Type| self.clone_fact_at(t, depth + 1);
        match ty {
            Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool | Type::String => {
                CloneFact::Clone
            }
            // shared references, raw pointers and fn pointers are Copy
            Type::Reference(_) | Type::RawPointer { .. } | Type::FunctionPointer { .. } => {
                CloneFact::Clone
            }
            Type::MutableReference(_) => CloneFact::NotClone,
            Type::Option(t) | Type::Vec(t) | Type::Array(t, _) => rec(t),
            Type::Result(a, b) => CloneFact::all([rec(a), rec(b)]),
            Type::Tuple(ts) => CloneFact::all(ts.iter().map(rec)),
            Type::TraitObject(_) | Type::ClosureTrait { .. } => CloneFact::NotClone,
            // an opaque `impl Trait` is Clone only when its bound says so, which it does not here
            Type::ImplTrait(_) => CloneFact::Unknown,
            Type::Generic(name) => self.generic_clone_fact(name),
            Type::Parameterized(base, args) => {
                let leaf = crate::type_classification::type_name_leaf(base);
                // shared-ownership wrappers and channel senders are Clone whatever they carry
                if crate::type_classification::is_shared_ownership_wrapper(leaf) || leaf == "Sender"
                {
                    return CloneFact::Clone;
                }
                if crate::type_classification::is_std_non_auto_debug_clone_type(leaf) {
                    return CloneFact::NotClone;
                }
                let head = if STD_CLONE_WHEN_ARGS_ARE.contains(&leaf) {
                    CloneFact::Clone
                } else {
                    self.named_clone_fact(leaf, depth)
                };
                // a derived `Clone` on a generic type holds when its arguments are Clone
                CloneFact::all(std::iter::once(head).chain(args.iter().map(rec)))
            }
            Type::Custom(name) => {
                let base = name.split('<').next().unwrap_or(name);
                let leaf = crate::type_classification::type_name_leaf(base);
                if matches!(leaf, "String" | "string" | "str")
                    || crate::type_classification::is_copy_primitive(leaf)
                {
                    return CloneFact::Clone;
                }
                if self
                    .current_function_type_bounds
                    .iter()
                    .any(|(n, _)| n == leaf)
                    || self
                        .current_impl_generic_type_params
                        .iter()
                        .any(|n| n == leaf)
                {
                    return self.generic_clone_fact(leaf);
                }
                self.named_clone_fact(leaf, depth)
            }
            Type::Associated(..) | Type::Infer => CloneFact::Unknown,
        }
    }

    /// A generic parameter is Clone when its declared bounds say so (`T: Clone`, `T: Copy`).
    fn generic_clone_fact(&self, name: &str) -> CloneFact {
        let bounded = self
            .current_function_type_bounds
            .iter()
            .filter(|(n, _)| n == name)
            .flat_map(|(_, bounds)| bounds.iter())
            .any(|b| {
                matches!(
                    crate::type_classification::type_name_leaf(b),
                    "Clone" | "Copy"
                )
            });
        if bounded {
            CloneFact::Clone
        } else {
            CloneFact::Unknown
        }
    }

    /// A named type: an alias is its target; a crate enum always derives `Clone`; a crate struct derives it when it is
    /// listed or no field precludes the auto-derive; a hand-written `impl Clone` is Clone; a scanned runtime type is
    /// Clone unless the runtime registry lists it as not Clone. Anything else is unknown.
    fn named_clone_fact(&self, leaf: &str, depth: usize) -> CloneFact {
        let decls = &self.idiom.clone_decls;
        if let Some(target) = decls.aliases.get(leaf) {
            return self.clone_fact_at(target, depth + 1);
        }
        if decls.clone_impls.contains(leaf) || self.is_type_copy(&Type::Custom(leaf.to_string())) {
            return CloneFact::Clone;
        }
        if self.type_is_declared_in_crate(leaf) {
            if decls.enums.contains(leaf) || decls.listed_clone.contains(leaf) {
                return CloneFact::Clone;
            }
            return if self.trait_object_types.contains(leaf) {
                CloneFact::NotClone
            } else {
                CloneFact::Clone
            };
        }
        if crate::type_classification::is_std_non_auto_debug_clone_type(leaf)
            || self.type_is_runtime_non_clone(&Type::Custom(leaf.to_string()))
        {
            return CloneFact::NotClone;
        }
        let runtime_known = self
            .signature_registry
            .runtime_module_for_type(leaf)
            .is_some()
            || self
                .global_signature_registry
                .as_ref()
                .is_some_and(|g| g.runtime_module_for_type(leaf).is_some());
        if runtime_known {
            CloneFact::Clone
        } else {
            CloneFact::Unknown
        }
    }

    /// The declared parameter types of a fn-pointer binding named `callee`: a local of that type shadows a parameter.
    pub(in crate::codegen::rust) fn fn_pointer_binding_formals(
        &self,
        callee: &str,
    ) -> Option<&[Type]> {
        let declared = match self.local_var_types.get(callee) {
            Some(t) => Some(t),
            None => self
                .current_function_params
                .iter()
                .find(|p| p.name == callee)
                .map(|p| &p.type_),
        };
        match declared? {
            Type::FunctionPointer { params, .. } => Some(params.as_slice()),
            _ => None,
        }
    }

    /// The adapter's closure type is not declared, so the element's references are unknown: an owned formal cannot be
    /// realized without guessing. A shared formal takes the element as it is.
    pub(in crate::codegen::rust) fn report_unknown_adapter_element(
        &self,
        callee: &str,
        formal: &Type,
        method: &str,
    ) {
        if matches!(formal, Type::Reference(_) | Type::MutableReference(_))
            || crate::codegen::rust::types::is_windjammer_text_type(formal)
        {
            return;
        }
        let msg = format!(
            "function pointer `{callee}` is passed to `{method}`, whose element type is not known here; wrap it in a closure that names the element"
        );
        self.report_boundary_error(msg);
    }

    /// Realize `elem` (the adapter's element binding, declared `elem_decl`) for parameter `index` of the fn-pointer
    /// binding `callee`. Reports a diagnostic when the element has to be copied and cannot be.
    pub(in crate::codegen::rust) fn realize_borrowed_element_for_fn_pointer(
        &self,
        callee: &str,
        index: usize,
        formal: &Type,
        elem_decl: &Type,
        elem: &str,
    ) -> String {
        let (depth, base) = super::method_call_expression_generation::reference_depth(elem_decl);
        let adapt = owned_param_from_borrowed_arg(
            base,
            depth,
            formal,
            self.is_type_copy(base),
            self.type_clone_fact(base),
        );
        match adapt {
            ArgAdapt::Move => elem.to_string(),
            ArgAdapt::Lend => format!("&{elem}"),
            ArgAdapt::Deref(n) => format!("{}{elem}", "*".repeat(n)),
            ArgAdapt::Clone => {
                let rust_ty = self.type_to_rust(base);
                if rust_ty
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
                {
                    format!("{rust_ty}::clone({elem})")
                } else {
                    format!("<{rust_ty}>::clone({elem})")
                }
            }
            ArgAdapt::Error => {
                let ty = self.type_to_rust(base);
                let msg = format!(
                    "function pointer `{callee}` takes its parameter {index} as an owned `{ty}`, but the iterator hands it a borrowed element and `{ty}` is not Clone: declare `fn(&{ty})` or iterate by value"
                );
                self.report_boundary_error(msg);
                elem.to_string()
            }
            ArgAdapt::UnknownClone => {
                let ty = self.type_to_rust(base);
                let msg = format!(
                    "function pointer `{callee}` takes its parameter {index} as an owned `{ty}`, but the iterator hands it a borrowed element and the declarations do not say whether `{ty}` is Clone: declare `fn(&{ty})`, add a `Clone` bound or derive, or iterate by value"
                );
                self.report_boundary_error(msg);
                elem.to_string()
            }
        }
    }

    fn report_boundary_error(&self, msg: String) {
        let mut errors = self.boundary_signature_errors.borrow_mut();
        if !errors.contains(&msg) {
            errors.push(msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> Type {
        Type::Custom("Item".to_string())
    }

    #[test]
    fn owned_element_moves() {
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 0, &item(), false, CloneFact::Clone),
            ArgAdapt::Move
        );
    }

    #[test]
    fn copy_element_derefs_each_reference() {
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 1, &item(), true, CloneFact::Clone),
            ArgAdapt::Deref(1)
        );
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 2, &item(), true, CloneFact::Clone),
            ArgAdapt::Deref(2)
        );
    }

    #[test]
    fn clone_element_clones_at_any_depth() {
        for depth in [1, 2, 3] {
            assert_eq!(
                owned_param_from_borrowed_arg(&item(), depth, &item(), false, CloneFact::Clone),
                ArgAdapt::Clone
            );
        }
    }

    #[test]
    fn non_clone_element_is_an_error() {
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 2, &item(), false, CloneFact::NotClone),
            ArgAdapt::Error
        );
    }

    #[test]
    fn unknown_clone_fact_is_reported_not_assumed() {
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 1, &item(), false, CloneFact::Unknown),
            ArgAdapt::UnknownClone
        );
        // an owned element never needs the fact
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 0, &item(), false, CloneFact::Unknown),
            ArgAdapt::Move
        );
    }

    #[test]
    fn clone_fact_of_a_compound_is_decided_by_its_parts() {
        let (yes, no, unknown) = (CloneFact::Clone, CloneFact::NotClone, CloneFact::Unknown);
        assert_eq!(CloneFact::all([yes, yes]), yes);
        assert_eq!(CloneFact::all([yes, unknown]), unknown);
        assert_eq!(CloneFact::all([unknown, no]), no);
    }

    #[test]
    fn shared_formal_takes_the_element_as_given() {
        let formal = Type::Reference(Box::new(item()));
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 2, &formal, false, CloneFact::NotClone),
            ArgAdapt::Move
        );
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 0, &formal, false, CloneFact::NotClone),
            ArgAdapt::Lend
        );
    }
}
