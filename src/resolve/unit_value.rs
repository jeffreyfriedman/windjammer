//! `Name.method(..)` on a unit struct: the bare name of `struct Logger;` is also its value, so
//! `Logger.log("x")` calls a method on that value when `log` takes `self`. On every other type the
//! name is only a path root, and its functions are reached with `::`.
//!
//! [`is_unit_value_call`] is the one place that decides this. `wj check` leaves exactly these calls
//! out of WJ0213, and the Rust backend keeps the dot for exactly these calls.

use crate::parser::ast::core::{FunctionDecl, Item, Parameter, StructDecl};
use std::collections::{HashMap, HashSet};

/// What one scope (a file, or every file of a crate) declares that decides [`is_unit_value_call`].
#[derive(Debug, Clone, Default)]
pub struct UnitValueFacts {
    /// Struct or enum name -> whether a declaration of that name in the scope is a unit struct.
    types: HashMap<String, bool>,
    /// Type name -> the functions with a `self` receiver that its impl blocks define.
    self_fns: HashMap<String, HashSet<String>>,
    /// Type name -> the traits its impl blocks implement (last path segment).
    traits_of: HashMap<String, HashSet<String>>,
    /// Trait name -> its methods with a `self` receiver and a default body.
    default_fns: HashMap<String, HashSet<String>>,
}

impl UnitValueFacts {
    /// The facts of one file.
    pub fn of(items: &[Item<'_>]) -> Self {
        let mut facts = Self::default();
        facts.add(items);
        facts
    }

    /// Adds the declarations of one file, inline modules included.
    pub fn add(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Struct { decl, .. } => {
                    *self.types.entry(decl.name.clone()).or_default() |= is_unit_struct(decl);
                }
                Item::Enum { decl, .. } => {
                    self.types.entry(decl.name.clone()).or_default();
                }
                Item::Impl { block, .. } => {
                    let ty = base_name(&block.type_name);
                    let fns = block.functions.iter().filter(|f| fn_takes_self(f));
                    let into = self.self_fns.entry(ty.to_string()).or_default();
                    into.extend(fns.map(|f| f.name.clone()));
                    if let Some(tr) = &block.trait_name {
                        let into = self.traits_of.entry(ty.to_string()).or_default();
                        into.insert(base_name(tr).to_string());
                    }
                }
                Item::Trait { decl, .. } => {
                    let into = self.default_fns.entry(decl.name.clone()).or_default();
                    let defaults = decl.methods.iter().filter(|m| m.body.is_some());
                    into.extend(
                        defaults
                            .filter(|m| takes_self(&m.parameters))
                            .map(|m| m.name.clone()),
                    );
                }
                Item::Mod { items, .. } => self.add(items),
                _ => {}
            }
        }
    }
}

/// Is `name.method(..)` a call on the value of the unit struct `name`? True only when `name` is
/// declared as a unit struct and `method` is declared for it with a `self` receiver, in its impl
/// blocks or as a default method of a trait it implements. `file` holds the declarations of the file
/// the call is in, which win over a type of the same name elsewhere in the crate (`crate_wide`).
/// The caller has already ruled out a local or a constant called `name`.
pub fn is_unit_value_call(
    file: &UnitValueFacts,
    crate_wide: &UnitValueFacts,
    name: &str,
    method: &str,
) -> bool {
    let declared = file.types.get(name).or_else(|| crate_wide.types.get(name));
    let scopes = [file, crate_wide];
    let has = |map: &HashMap<String, HashSet<String>>, key: &str| {
        map.get(key).is_some_and(|fns| fns.contains(method))
    };
    declared == Some(&true)
        && (scopes.iter().any(|s| has(&s.self_fns, name))
            || scopes
                .iter()
                .filter_map(|s| s.traits_of.get(name))
                .flatten()
                .any(|tr| scopes.iter().any(|s| has(&s.default_fns, tr))))
}

/// `struct Name;` or `struct Name {}`, both emitted as `struct Name;`. An extern struct has no value to name.
fn is_unit_struct(s: &StructDecl<'_>) -> bool {
    s.fields.is_empty() && s.tuple_fields.is_none() && !s.is_extern
}

fn fn_takes_self(f: &FunctionDecl<'_>) -> bool {
    takes_self(&f.parameters)
}

fn takes_self(params: &[Parameter<'_>]) -> bool {
    params.iter().any(|p| p.name == "self")
}

/// `ports::Port<T>` -> `Port`.
fn base_name(written: &str) -> &str {
    let path = written.split('<').next().unwrap_or(written).trim();
    path.rsplit("::").next().unwrap_or(path)
}
