//! Type parameters: what each one of a declaration stands for in one use of it (`T` is `string` in `Boxed<string>`).

use super::value_type::{opaque, ValueType, Why};
use std::collections::BTreeMap;

/// What each type parameter stands for in one use.
pub type Bindings = BTreeMap<String, ValueType>;

/// Every parameter open.
pub(super) fn open(generics: &[String]) -> Bindings {
    generics
        .iter()
        .map(|g| (g.clone(), opaque(Why::Unfixed)))
        .collect()
}

impl ValueType {
    /// `self`, a declared type, with its own type parameters replaced by what `bound` holds.
    pub fn substitute(&self, bound: &Bindings) -> ValueType {
        match self {
            ValueType::Param(n) => bound.get(n).cloned().unwrap_or_else(|| self.clone()),
            _ => self.map_parts(&mut |t| t.substitute(bound)),
        }
    }

    /// Add the type parameters `self` mentions to `names`.
    pub fn parameters(&self, names: &mut Vec<String>) {
        match self {
            ValueType::Param(n) if !names.contains(n) => names.push(n.clone()),
            _ => self.parts().into_iter().for_each(|t| t.parameters(names)),
        }
    }
}
