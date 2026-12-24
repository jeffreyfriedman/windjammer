//! Parameter modes the declaration decides: an `edit` parameter is the caller's place, any other is read-only. One
//! decision for the signature, the IR, code generation, the interpreter and the mutability check.

use super::{AnalyzedFunction, Analyzer, OwnershipMode, SignatureRegistry};
use crate::parser::{FunctionDecl, Parameter, Type};
use crate::type_classification::is_copy_pass_by_value_formal;
use std::collections::{HashMap, HashSet};

/// Declared with a scalar type and not `mut`: when it is `edit`, a write is the caller's, whatever else the body does
/// with the value. Those uses read a copy.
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
    /// The last word on parameter modes: a parameter is changed by its caller only when it says `edit` (or is a game
    /// lifecycle's state, or a `@render3d` camera). The body's writes never upgrade an unmarked one; writing it is WJ0218.
    pub(super) fn settle_written_params(
        &self,
        func: &FunctionDecl<'ast>,
        modes: &mut HashMap<String, OwnershipMode>,
    ) {
        use crate::parser::DecoratorKind;
        let lifecycle = func
            .decorators
            .iter()
            .any(|d| d.kind().is_some_and(DecoratorKind::is_game_lifecycle));
        let render3d = func
            .decorators
            .iter()
            .any(|d| d.is(DecoratorKind::Render3d));
        for (i, param) in func
            .parameters
            .iter()
            .enumerate()
            .filter(|(_, p)| p.name != "self")
        {
            let given = (lifecycle && i == 0) || (render3d && i == 2);
            if crate::parser::edit_marker::is_edit_parameter(param) {
                modes.insert(param.name.clone(), OwnershipMode::MutBorrowed);
            } else if !given
                && modes.get(&param.name) == Some(&OwnershipMode::MutBorrowed)
                && !matches!(param.type_, Type::MutableReference(_))
            {
                let read = if self.is_copy_type(&param.type_) {
                    OwnershipMode::Owned
                } else {
                    OwnershipMode::Borrowed
                };
                modes.insert(param.name.clone(), read);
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
