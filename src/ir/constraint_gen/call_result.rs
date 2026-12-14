//! TY-CALL-RESULT: the callee's declared return type (and the language-level owned-string converts) written onto a call result.

use super::*;

impl<'a, 'ast> AstConstraintWalker<'a, 'ast> {
    /// Write callee return type (and language-level `.to_string()` / `.string()`) onto
    /// the call result so later call sites see Owned String, not the receiver type.
    pub(super) fn emit_call_result_type_constraints(
        &mut self,
        result: ConstraintVar,
        sig: Option<&FunctionSignature>,
        method: Option<&str>,
        receiver: Option<ConstraintVar>,
    ) {
        if let Some(sig) = sig {
            if let Some(ret) = sig.return_type.as_ref() {
                let base = parser_type_to_base_type(ret);
                if numeric::is_self_type(ret) {
                    // A signature that returns `Self` (`Vec::to_vec`, `Vec::clone`) returns the receiver's own type:
                    // the result is the receiver's variable, never a type literally named `Self` (which would
                    // contradict the declared type of the binding and lose its element width).
                    if let (true, Some(recv)) = (sig.has_self_receiver, receiver) {
                        self.cs.add_because(Constraint::TypeEquals(result, recv), tagged("TY-CALL-RESULT"));
                    }
                } else if base != BaseType::Inferred {
                    self.cs.add_because(Constraint::TypeIs(result, base), tagged("TY-CALL-RESULT"));
                }
                let ret_own = self.ownership_mode_to_owned(sig.return_ownership);
                self.cs.add_because(Constraint::OwnershipIs(result, ret_own), tagged("RET-OWNED"));
            }
        }
        if method.is_some_and(crate::type_classification::is_language_level_owned_string_convert) {
            self.cs.add_because(Constraint::TypeIs(result, BaseType::String), tagged("TY-CALL-RESULT"));
            self.cs
                .add_because(Constraint::OwnershipIs(result, OwnedType::Owned), tagged("VAL-OWNED"));
        }
    }
}
