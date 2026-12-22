//! The decorators the compiler itself gives a meaning to, each spelled once.
//!
//! A decorator on an item (`@derive(..)`, `@test`, `@export`) is a declaration by the user. The deciding layers
//! (analyzer, IR, codegen) ask `Decorator::is(DecoratorKind::X)` or match on `Decorator::kind()`; they never compare
//! the decorator's name with a string. Any other name (`@serde(..)`, `@inline`) has no kind and is passed through.
//!
//! The kinds themselves are declared in `crate::decorator_registry` (the support layer, below the parser); this
//! module ties them to the AST's `Decorator`.

use super::core::Decorator;
pub use crate::decorator_registry::DecoratorKind;

impl Decorator<'_> {
    /// The kind this decorator declares, `None` for a name the compiler passes through.
    pub fn kind(&self) -> Option<DecoratorKind> {
        DecoratorKind::from_name(&self.name)
    }

    /// Is this the decorator `kind`?
    pub fn is(&self, kind: DecoratorKind) -> bool {
        self.name == kind.name()
    }
}

impl Decorator<'_> {
    /// The trait names this decorator lists (`@derive(Eq, (Ord, Hash))` gives `Eq`, `Ord`, `Hash`), appended to `out`.
    pub fn collect_trait_identifiers(&self, out: &mut Vec<String>) {
        fn walk(e: &super::core::Expression<'_>, out: &mut Vec<String>) {
            match e {
                super::core::Expression::Identifier { name, .. } => out.push(name.clone()),
                super::core::Expression::Tuple { elements, .. } => elements.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        for (_key, expr) in &self.arguments {
            walk(expr, out);
        }
    }
}

impl DecoratorKind {
    /// The first decorator of this kind in `decorators`.
    pub fn find<'d, 'ast>(self, decorators: &'d [Decorator<'ast>]) -> Option<&'d Decorator<'ast>> {
        decorators.iter().find(|d| d.is(self))
    }

    /// Does `decorators` declare this kind?
    pub fn on(self, decorators: &[Decorator<'_>]) -> bool {
        self.find(decorators).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_round_trips_through_its_name_and_names_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for &kind in DecoratorKind::ALL {
            assert_eq!(DecoratorKind::from_name(kind.name()), Some(kind));
            assert!(seen.insert(kind.name()), "{} is declared twice", kind.name());
        }
    }

    #[test]
    fn a_passed_through_name_has_no_kind_and_matching_is_exact() {
        for name in ["serde", "inline", "Derive", "derive_more", "tests", ""] {
            assert_eq!(DecoratorKind::from_name(name), None, "{name}");
        }
        let d = Decorator { name: "derive".to_string(), arguments: Vec::new() };
        assert!(d.is(DecoratorKind::Derive) && !d.is(DecoratorKind::Auto));
        assert_eq!(d.kind(), Some(DecoratorKind::Derive));
        let ds = [Decorator { name: "serde".to_string(), arguments: Vec::new() }, d];
        assert!(DecoratorKind::Derive.on(&ds) && !DecoratorKind::Test.on(&ds));
        assert_eq!(DecoratorKind::Derive.find(&ds).map(|d| d.name.as_str()), Some("derive"));
    }
}

/// A derivable trait the compiler itself decides on, spelled once. Codegen asks a trait list whether it names the trait
/// (`DerivableTrait::Copy.listed_in(&traits)`) instead of comparing the list's strings with a literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DerivableTrait {
    Copy,
}

impl DerivableTrait {
    /// The name `@derive(..)` and the emitted `#[derive(..)]` spell for this trait.
    pub fn name(self) -> &'static str {
        match self {
            DerivableTrait::Copy => "Copy",
        }
    }

    /// Does this list of trait names (from `@derive(..)` or an inferred set) contain the trait?
    pub fn listed_in(self, names: &[String]) -> bool {
        names.iter().any(|n| n == self.name())
    }

    /// Remove the trait from a list of trait names.
    pub fn remove_from(self, names: &mut Vec<String>) {
        names.retain(|n| n != self.name());
    }

    /// Append the trait's name to a list of trait names.
    pub fn push_onto(self, names: &mut Vec<String>) {
        names.push(self.name().to_string());
    }
}
