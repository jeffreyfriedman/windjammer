//! Type parameters: what each one of a declaration stands for in one use of it (`T` is `string` in `first(["a"])`).
//! A use starts with every parameter open, learns from each value it is given, and reads the declared types with what
//! it learned.

use super::value_type::{opaque, Core, ValueType, Why};
use std::collections::BTreeMap;

/// What each type parameter stands for in one use (`Opaque(Unfixed)` until an argument says).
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

    /// Bind the type parameters of `self`, a declared type, from the type of the value it receives.
    pub fn bind(&self, actual: &ValueType, bound: &mut Bindings) {
        match (self, actual) {
            (ValueType::Param(n), t) => {
                if let Some(slot) = bound.get_mut(n) {
                    if let Some(both) = slot.merge(t) {
                        *slot = both;
                    }
                }
            }
            // A sequence slot takes any value a `for` loop can walk.
            (ValueType::Core(Core::Sequence, ts), t)
                if ts.len() == 1 && !matches!(t, ValueType::Opaque(_)) =>
            {
                ts[0].bind(&t.element(), bound)
            }
            (ValueType::List(e), ValueType::FixedList(t, _) | ValueType::List(t)) => {
                e.bind(t, bound)
            }
            _ if self.same_shape(actual) => {
                for (a, b) in self.parts().into_iter().zip(actual.parts()) {
                    a.bind(b, bound);
                }
            }
            _ => {}
        }
    }
}
