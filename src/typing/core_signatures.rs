//! The methods and functions of the core types (`std/rust_core.wji`) as signatures in value types: which surface a
//! receiver's type has, and what the surface's own type parameters stand for in it.

use super::core_surface::{self_type, CoreSurface};
use super::signature::Signature;
use super::type_parameters::Bindings;
use super::typed_body::Use;
use super::value_type::{opaque, Core, ValueType, Why};
use crate::parser::Type;

/// In front of a type parameter that the surface declares, so it is not taken for one of the program's.
const OF_SURFACE: &str = "core ";
/// The surface of the methods every core type has.
const ANY: &str = "Any";
/// The methods that give another value of the receiver's type.
const SAME_TYPE: [&str; 2] = ["clone", "to_owned"];
/// The method that gives the type its context wants.
const CONVERT: &str = "into";

/// A declaration of the surface: its type parameters, the method's own, the parameters and the result.
type Declared = (Vec<String>, Vec<String>, Vec<Type>, Option<Type>);

fn signature(
    (generics, own, params, result): Declared,
    args: &[ValueType],
    receiver: bool,
) -> Signature {
    // The surface's `T` is not the program's: a receiver of type `List<T>` in a generic function keeps its own.
    let core = |n: &str| format!("{OF_SURFACE}{n}");
    let mut all: Vec<String> = generics.iter().chain(&own).map(|n| core(n)).collect();
    // The enumerable methods use a type parameter without declaring it (`group_by(self, key: fn(T) -> K)`).
    let is_parameter = |n: &str| {
        generics.iter().chain(&own).any(|g| g == n)
            || matches!(n.as_bytes(), [c] if c.is_ascii_uppercase())
    };
    // The receiver fixes its own parameters; a receiver that does not know one yet leaves it open.
    let known: Bindings = generics
        .iter()
        .map(|n| core(n))
        .zip(args.iter().cloned())
        .filter(|(_, t)| t.opaque().is_none())
        .collect();
    let read = |t: &Type| {
        let own = |n: &str, _| is_parameter(n).then(|| ValueType::Param(core(n)));
        ValueType::declared(t, &own).substitute(&known)
    };
    let params: Vec<ValueType> = params.iter().map(read).collect();
    let result = result.as_ref().map_or(ValueType::Unit, read);
    params
        .iter()
        .chain([&result])
        .for_each(|t| t.parameters(&mut all));
    all.retain(|n| n.starts_with(OF_SURFACE));
    Signature {
        generics: all,
        receiver: receiver.then_some(ValueType::Unit),
        receiver_params: generics.iter().map(|n| core(n)).collect(),
        params,
        result,
    }
}

/// The surface of the methods only one float width has.
fn float_surface(of: Option<&ValueType>) -> Option<&'static str> {
    match of {
        Some(ValueType::Float { bits: 32 }) => Some("F32"),
        Some(ValueType::Float { .. }) => Some("F64"),
        _ => None,
    }
}

impl CoreSurface {
    /// `Vec::new`, `f64::MAX`: a function or a constant of the core type `ty`.
    pub(super) fn associated(&self, ty: &ValueType, name: &str) -> Option<Signature> {
        let (surface, args) = ty.surface()?;
        let found = float_surface(args.first())
            .and_then(|w| self.declared_static(w, name))
            .or_else(|| self.declared_static(surface, name))?;
        Some(signature(found, &args, false))
    }

    /// The declared method of a core type; every list method is also a method of a map's or a set's entries.
    pub(super) fn method(&self, on: &ValueType, method: &str) -> Option<Signature> {
        let (surface, args) = on.surface()?;
        // `own`: the surface's arguments are the receiver's own parts, in the order the receiver keeps them. A
        // fallback surface (`Any`, the items of a walked receiver) is about another type, so it names no receiver part.
        let found = |s: &str, args: &[ValueType], own: bool| {
            self.declared(s, method).map(|d| {
                let mut sig = signature(d, args, true);
                if !own {
                    sig.receiver_params.clear();
                }
                sig
            })
        };
        let mut parts = 0;
        on.map_parts(&mut |t| {
            parts += 1;
            t.clone()
        });
        float_surface(args.first())
            .filter(|_| matches!(on, ValueType::Float { .. }))
            .and_then(|w| found(w, &args, true))
            .or_else(|| found(surface, &args, true))
            .or_else(|| match on {
                ValueType::Core(Core::SortedMap, _) => found("HashMap", &args, true),
                ValueType::Core(Core::SortedSet, _) => found("HashSet", &args, true),
                _ => None,
            })
            .or_else(|| {
                let walked = !matches!(on.element(), ValueType::Opaque(Why::NoRule))
                    && !matches!(on, ValueType::Optional(_));
                let items = [on.element()];
                // The items are the receiver's part only when it has just the one (`List<T>`, not `Map<K, V>`).
                let own = parts == 1;
                walked
                    .then(|| {
                        found("Iterator", &items, own).or_else(|| found("Enumerable", &items, own))
                    })
                    .flatten()
            })
            .or_else(|| found(ANY, std::slice::from_ref(on), false))
    }

    /// The result of a method any type can have from a trait of the core.
    pub(super) fn any_method(
        &self,
        ty: &ValueType,
        method: &str,
        want: Option<&ValueType>,
    ) -> ValueType {
        if SAME_TYPE.contains(&method) {
            return ty.clone();
        }
        if method == CONVERT {
            return want.cloned().unwrap_or(opaque(Why::Trait));
        }
        self.declared(ANY, method).map_or(opaque(Why::Trait), |d| {
            signature(d, std::slice::from_ref(ty), true).result
        })
    }

    /// Whether `method` changes the core value it is called on.
    pub(super) fn changes(&self, on: &ValueType, method: &str) -> bool {
        on.surface()
            .is_some_and(|(s, _)| self.changes_receiver(&self_type(s, &[]), method) == Some(true))
    }

    /// What `method` does with each of its `n` arguments. The surface spells it; the value type does not.
    pub(super) fn uses(&self, on: &ValueType, method: &str, n: usize) -> Vec<Use> {
        let declared = on
            .surface()
            .and_then(|(s, _)| self.declared(s, method))
            .map(|(_, _, params, _)| params)
            .unwrap_or_default();
        (0..n)
            .map(|i| match declared.get(i) {
                Some(Type::Reference(_)) => Use::Shared,
                Some(Type::MutableReference(_)) => Use::Changed,
                _ => Use::Moved,
            })
            .collect()
    }

    /// The parameter and the result of a method of the option `on` that is declared with one parameter first, when it
    /// takes the option's default, or a function that makes it, and gives the option's own type.
    pub(super) fn default_slot(&self, on: &ValueType, method: &str) -> Option<DefaultSlot> {
        let (generics, _, params, result) = self.declared(on.surface()?.0, method)?;
        let read = |t: &Type| {
            let own = |n: &str, _| {
                generics
                    .iter()
                    .any(|g| g == n)
                    .then(|| ValueType::Param(n.to_string()))
            };
            ValueType::declared(t, &own)
        };
        let (slot, held) = (params.first().map(read)?, result.as_ref().map(read)?);
        let made = match &slot {
            ValueType::Param(_) if slot == held => false,
            ValueType::Function { params, result } if params.is_empty() && **result == held => true,
            _ => return None,
        };
        Some(DefaultSlot {
            generics,
            slot,
            made,
        })
    }
}

/// See [`CoreSurface::default_slot`].
pub(super) struct DefaultSlot {
    generics: Vec<String>,
    slot: ValueType,
    /// The method takes a function that makes the default, not the default itself.
    pub(super) made: bool,
}

impl DefaultSlot {
    /// The parameter's type in an option of `held`.
    pub(super) fn of(&self, held: &ValueType) -> ValueType {
        let bound = self.generics.iter().map(|g| (g.clone(), held.clone()));
        self.slot.substitute(&bound.collect())
    }
}
