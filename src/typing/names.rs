//! What a name means in a body when no local has it: a constant, a variant, a function, an item of a core type, or a
//! path (a module or a type in front of `::` or `.`), which has no value.

use super::core_surface::CoreSurface;
use super::declarations::Declarations;
use super::value_type::{opaque, ValueType, Why};
use crate::intrinsics::Intrinsic;
use crate::parser::Type;
use crate::type_classification::{
    is_option_result_constructor, is_option_result_payload_constructor,
};

/// The declarations as one body sees them: with its type parameters and the type of its `self`.
pub(super) struct Names<'a> {
    pub(super) declarations: &'a Declarations,
    pub(super) core: &'a CoreSurface,
    pub(super) generics: Vec<String>,
    pub(super) owner: Option<ValueType>,
}

impl Names<'_> {
    pub(super) fn read_type(&self, t: &Type) -> ValueType {
        self.declarations
            .read(t, &self.generics, self.owner.as_ref())
    }

    fn type_named(&self, name: &str) -> ValueType {
        self.read_type(&Type::Custom(name.to_string()))
    }

    /// The type an `impl` block's `Self` names.
    fn owner_name(&self) -> Option<&str> {
        match &self.owner {
            Some(ValueType::User(n, _)) => Some(n),
            _ => None,
        }
    }

    /// `Self` and aliases replaced by the declared name they stand for.
    pub(super) fn declared_name(&self, path: &str) -> String {
        match self.owner_name() {
            Some(owner) if path == "Self" => owner.to_string(),
            _ => self.declarations.unaliased(path),
        }
    }

    /// The path of a call with `Self::` and aliases replaced.
    pub(super) fn called(&self, path: &str) -> String {
        match (self.owner_name(), path.strip_prefix("Self::")) {
            (Some(owner), Some(rest)) => format!("{owner}::{rest}"),
            _ => self.declarations.unaliased(path),
        }
    }

    /// The value of a name.
    pub(super) fn value(&self, name: &str, want: Option<&ValueType>) -> ValueType {
        let name = &self.declarations.unaliased(name);
        if is_option_result_constructor(name) && !is_option_result_payload_constructor(name) {
            // `None`
            return want
                .filter(|w| matches!(w, ValueType::Optional(_)))
                .cloned()
                .unwrap_or(ValueType::Optional(Box::new(opaque(Why::Unfixed))));
        }
        if let Some(t) = self.declarations.values.get(name) {
            return t.clone();
        }
        if let Some((e, f)) = self.declarations.variant(name) {
            return f.variant(e, want);
        }
        if let Some(sig) = self.declarations.function(name) {
            return ValueType::Function {
                params: sig.params.clone(),
                result: Box::new(sig.result.clone()),
            };
        }
        // `f64::MAX`, `Duration::ZERO`: a constant a core type declares.
        if let Some(sig) = name
            .rsplit_once("::")
            .and_then(|(ty, item)| self.core.associated(&self.type_named(ty), item))
        {
            return sig.result;
        }
        if self.declarations.is_std(name) && name.contains("::") {
            return opaque(Why::StdModule);
        }
        // A built-in function's name in front of its call.
        let built_in =
            Intrinsic::from_call_name(name).is_some() || is_option_result_payload_constructor(name);
        if built_in || self.is_path(name) {
            ValueType::Name
        } else {
            opaque(Why::Undeclared)
        }
    }

    /// Whether `name` is a module or a type.
    pub(super) fn is_path(&self, name: &str) -> bool {
        self.declarations.is_type(name)
            || self.declarations.is_module(name)
            || name == "Self"
            || matches!(name, "std" | "crate" | "super")
            || self.type_named(name) != opaque(Why::Undeclared)
    }

    /// Why nothing says what the call of `path` gives.
    pub(super) fn unknown_call(&self, path: &str) -> Why {
        match path.rsplit_once("::").map(|(ty, _)| self.type_named(ty)) {
            Some(ValueType::Opaque(why @ (Why::BackendType | Why::StdModule))) => why,
            _ if self.declarations.is_std(path) => Why::StdModule,
            Some(ValueType::Param(_)) => Why::Trait,
            _ => Why::Undeclared,
        }
    }
}
