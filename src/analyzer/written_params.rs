//! The mode of a scalar or string parameter the body writes: one decision for the signature, the IR, code generation,
//! the interpreter and the mutability check.

use super::{AnalyzedFunction, Analyzer, OwnershipMode, SignatureRegistry};
use crate::parser::{FunctionDecl, Parameter, Type};
use crate::type_classification::is_copy_pass_by_value_formal;
use std::collections::{HashMap, HashSet};

/// Declared by value with a scalar type and not `mut` (`mut` is the callee's own copy, SPEC-OWN-008): a write is the
/// caller's (SPEC-OWN-004), whatever else the body does with the value. Those uses read a copy.
pub fn is_shared_scalar_formal(param: &Parameter<'_>) -> bool {
    !param.is_mutable
        && param.name != "self"
        && param.pattern.is_none()
        && !matches!(param.type_, Type::Reference(_) | Type::MutableReference(_))
        && is_copy_pass_by_value_formal(&param.type_)
}

fn is_text_formal(param: &Parameter<'_>) -> bool {
    let text = matches!(param.type_, Type::String) || matches!(&param.type_, Type::Custom(n) if n == "string");
    text && !param.is_mutable && param.pattern.is_none()
}

/// A formal whose written mode is `&mut` whatever else the body does: a number (those uses read a copy), or a string
/// (moving a changed one out is refused: WJ0211).
pub fn is_written_through_formal(param: &Parameter<'_>) -> bool {
    is_shared_scalar_formal(param) || is_text_formal(param)
}

/// The signature keeps the mode the body's writes decided.
pub(super) fn writes_through(func: &AnalyzedFunction<'_>, param: &Parameter<'_>) -> bool {
    is_written_through_formal(param) && func.inferred_ownership.get(&param.name) == Some(&OwnershipMode::MutBorrowed)
}

impl<'ast> Analyzer<'ast> {
    /// The last word on written parameters. An earlier pass makes any `name + ..` an owned use, whatever the type;
    /// reading an operand asks nothing of the mode.
    pub(super) fn settle_written_params(
        &self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
        modes: &mut HashMap<String, OwnershipMode>,
        returned: &HashSet<String>,
    ) {
        for param in &func.parameters {
            // a changed string that is also returned is refused (WJ0211); its mode stays the solver's
            if !is_written_through_formal(param) || is_text_formal(param) && returned.contains(&param.name) {
                continue;
            }
            let live = Self::param_live_body(&param.name, &func.body);
            if self.is_mutated(&param.name, &live, registry, Some(&param.type_)) {
                modes.insert(param.name.clone(), OwnershipMode::MutBorrowed);
            }
        }
    }

    /// The formals of `func` that `ask` selects and the body writes, without those it also stores away.
    pub(super) fn written_parameters(
        &self,
        func: &FunctionDecl<'ast>,
        registry: &SignatureRegistry,
        ask: impl Fn(&Parameter<'ast>) -> bool,
    ) -> HashSet<String> {
        let written = |param: &&Parameter<'ast>| {
            let live = Self::param_live_body(&param.name, &func.body);
            let stored = || self.is_stored(&param.name, &live, registry) || self.is_stored_requiring_owned(&param.name, &param.type_, &live, registry);
            // storing a Copy value copies it (SPEC-OWN-004)
            self.is_mutated(&param.name, &live, registry, Some(&param.type_)) && (self.is_copy_type(&param.type_) || !stored())
        };
        func.parameters.iter().filter(|p| ask(p)).filter(written).map(|p| p.name.clone()).collect()
    }
}
