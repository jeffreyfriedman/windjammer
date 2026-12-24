//! One decision for an owned formal that receives a borrowed element (ADR-0051 D1.3).
//!
//! `pred(e)` where `pred: fn(Item)` is a function-pointer binding and `e` is the element an iterator adapter hands
//! its closure (`&Item`, `&&Item` for `filter` / `find`). The decision reads the element's declared type, its
//! reference depth, the fn-pointer's declared parameter type and the Copy / Clone facts of the element. The written
//! closure and the auto-wrap of a bare fn pointer both call it, so the rule has one site.

use crate::parser::Type;

use super::CodeGenerator;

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
}

/// `elem_ty` is the element's type under its references, `ref_depth` the number of references over it
/// (0 for an owned element, as with `into_iter`), `formal_ty` the fn-pointer's declared parameter type.
pub(in crate::codegen::rust) fn owned_param_from_borrowed_arg(
    elem_ty: &Type,
    ref_depth: usize,
    formal_ty: &Type,
    is_copy: bool,
    is_clone: bool,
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
        ArgAdapt::Deref(ref_depth)
    } else if is_clone {
        ArgAdapt::Clone
    } else {
        ArgAdapt::Error
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// Whether a type is `Clone`. A user struct is Clone unless a field precludes the auto-derive; any other type
    /// (a std type, a generic) is taken as Clone.
    fn type_is_clone(&self, ty: &Type) -> bool {
        match ty {
            Type::Custom(name) => match self.lookup_struct_field_types(name) {
                Some(fields) => !fields
                    .values()
                    .any(|f| self.type_precludes_auto_debug_clone(f)),
                None => true,
            },
            Type::TraitObject(_)
            | Type::ImplTrait(_)
            | Type::ClosureTrait { .. }
            | Type::FunctionPointer { .. } => false,
            _ => true,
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
        let mut errors = self.boundary_signature_errors.borrow_mut();
        if !errors.contains(&msg) {
            errors.push(msg);
        }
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
            self.type_is_clone(base),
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
                let mut errors = self.boundary_signature_errors.borrow_mut();
                if !errors.contains(&msg) {
                    errors.push(msg);
                }
                elem.to_string()
            }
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
            owned_param_from_borrowed_arg(&item(), 0, &item(), false, true),
            ArgAdapt::Move
        );
    }

    #[test]
    fn copy_element_derefs_each_reference() {
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 1, &item(), true, true),
            ArgAdapt::Deref(1)
        );
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 2, &item(), true, true),
            ArgAdapt::Deref(2)
        );
    }

    #[test]
    fn clone_element_clones_at_any_depth() {
        for depth in [1, 2, 3] {
            assert_eq!(
                owned_param_from_borrowed_arg(&item(), depth, &item(), false, true),
                ArgAdapt::Clone
            );
        }
    }

    #[test]
    fn non_clone_element_is_an_error() {
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 2, &item(), false, false),
            ArgAdapt::Error
        );
    }

    #[test]
    fn shared_formal_takes_the_element_as_given() {
        let formal = Type::Reference(Box::new(item()));
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 2, &formal, false, false),
            ArgAdapt::Move
        );
        assert_eq!(
            owned_param_from_borrowed_arg(&item(), 0, &formal, false, false),
            ArgAdapt::Lend
        );
    }
}
