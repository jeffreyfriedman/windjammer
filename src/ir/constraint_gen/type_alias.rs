//! `type` aliases are synonyms (SPEC-ITEM-006, ADR-0051 D3): the one depth-bounded resolver the numeric solver and
//! float inference share. Each alias is registered under its module-qualified path (`units::Meters`; a crate-root
//! alias under its bare name), so two modules may each declare a `Speed`. A written path (bare `Meters`, qualified
//! `units::Meters` or `crate::units::Meters`, or the parser's `Associated("Units", "Meters")`) resolves against the
//! scope it is written in, through the struct registry's resolution (`struct_field_registry`), so an alias path and a
//! struct path mean the same declaration: the current module first, then the file's `use` imports (glob imports
//! included), then the crate root.

use std::collections::HashMap;

use crate::analyzer::AnalyzedFunction;
use crate::parser::Type;
use crate::type_inference::struct_field_registry as registry;

/// Aliases by module-qualified path: (the alias's generic parameters, its target).
pub(crate) type AliasRegistry = HashMap<String, (Vec<String>, Type)>;

/// Where a written type is read.
#[derive(Clone, Copy)]
pub(crate) struct AliasScope<'s> {
    /// The module the type is written in, keyed the way its registry keys aliases (empty at the crate root).
    pub module: &'s [String],
    /// The aliases the file's `use` items bind: bare name -> registry key (`struct_field_registry::use_import_keys`).
    pub imports: &'s HashMap<String, String>,
}

impl<'s> AliasScope<'s> {
    /// The scope of a function body: its inline module path and its file's alias imports (the analyzer keys aliases
    /// by the inline module path, the identity `AnalyzedFunction::module_path` carries).
    pub(crate) fn of_function(analyzed: &'s AnalyzedFunction<'_>) -> Self {
        Self {
            module: &analyzed.module_path,
            imports: analyzed.alias_imports.as_ref(),
        }
    }
}

/// `ty` with every alias it names replaced by its target (`Pair<int>` with `type Pair<T> = (T, T)` is
/// `(int, int)`), each alias resolved in `scope`. Chains deeper than 8 (a cycle) stop unexpanded.
pub(crate) fn expand_aliases(ty: &Type, aliases: &AliasRegistry, scope: AliasScope<'_>) -> Type {
    expand(ty, aliases, scope, 0)
}

fn expand(ty: &Type, aliases: &AliasRegistry, scope: AliasScope<'_>, depth: usize) -> Type {
    if depth > 8 || aliases.is_empty() {
        return ty.clone();
    }
    let rec = |t: &Type| expand(t, aliases, scope, depth + 1);
    match ty {
        Type::Custom(n) => match resolve_alias(n, aliases, scope) {
            Some((key, (params, target))) if params.is_empty() => {
                expand_declared(key, target, aliases, scope, depth)
            }
            _ => ty.clone(),
        },
        Type::Associated(base, name) => {
            match resolve_alias(&format!("{base}::{name}"), aliases, scope) {
                Some((key, (params, target))) if params.is_empty() => {
                    expand_declared(key, target, aliases, scope, depth)
                }
                _ => ty.clone(),
            }
        }
        Type::Parameterized(n, args) => match resolve_alias(n, aliases, scope) {
            Some((key, (params, target))) if params.len() == args.len() => {
                let args: Vec<Type> = args.iter().map(rec).collect();
                expand_declared(
                    key,
                    &substitute_params(target, params, &args),
                    aliases,
                    scope,
                    depth,
                )
            }
            _ => Type::Parameterized(n.clone(), args.iter().map(rec).collect()),
        },
        Type::Vec(x) => Type::Vec(Box::new(rec(x))),
        Type::Option(x) => Type::Option(Box::new(rec(x))),
        Type::Reference(x) => Type::Reference(Box::new(rec(x))),
        Type::MutableReference(x) => Type::MutableReference(Box::new(rec(x))),
        Type::Array(x, n) => Type::Array(Box::new(rec(x)), *n),
        Type::Result(a, b) => Type::Result(Box::new(rec(a)), Box::new(rec(b))),
        Type::Tuple(xs) => Type::Tuple(xs.iter().map(rec).collect()),
        other => other.clone(),
    }
}

/// An alias's target names types in the module that declares the alias (`mod units { type Base = f32; type Meters =
/// Base }`: `units::Meters` read at the root is `units::Base`), so it expands in that module's scope.
fn expand_declared(
    key: &str,
    target: &Type,
    aliases: &AliasRegistry,
    scope: AliasScope<'_>,
    depth: usize,
) -> Type {
    let mut module: Vec<String> = key.split("::").map(str::to_string).collect();
    module.pop();
    expand(
        target,
        aliases,
        AliasScope {
            module: &module,
            imports: scope.imports,
        },
        depth + 1,
    )
}

/// The registered alias a written path names, with its registry key. A path resolves the way a `use` path does
/// (`struct_field_registry::resolve_use_path_to_qualified_key`: anchored by `crate::`, `self::` or `super::`, else
/// relative to the current module, then from the crate root). A bare name is the current module's alias, then the
/// one the file's `use` items bind (glob imports included), then the crate root's, then the one alias of that name a
/// single module declares (`struct_field_registry::unique_nested_key`, the struct registry's rule).
fn resolve_alias<'r>(
    written: &str,
    aliases: &'r AliasRegistry,
    scope: AliasScope<'_>,
) -> Option<(&'r str, &'r (Vec<String>, Type))> {
    let segs: Vec<String> = written.split("::").map(str::to_string).collect();
    let found = |key: &str| aliases.get_key_value(key).map(|(k, v)| (k.as_str(), v));
    if segs.len() > 1 {
        let key = registry::resolve_use_path_to_qualified_key(
            &segs,
            scope.module,
            aliases,
            &HashMap::new(),
        )?;
        return found(key.as_str());
    }
    found(registry::qualify_struct_key(scope.module, written).as_str())
        .or_else(|| {
            scope
                .imports
                .get(written)
                .and_then(|key| found(key.as_str()))
        })
        .or_else(|| found(written))
        .or_else(|| registry::unique_nested_key(aliases, written).map(|(k, v)| (k.as_str(), v)))
}

fn substitute_params(t: &Type, params: &[String], args: &[Type]) -> Type {
    let sub = |x: &Type| substitute_params(x, params, args);
    match t {
        Type::Custom(n) | Type::Generic(n) => params
            .iter()
            .position(|p| p == n)
            .map_or_else(|| t.clone(), |i| args[i].clone()),
        Type::Parameterized(n, xs) => Type::Parameterized(n.clone(), xs.iter().map(sub).collect()),
        Type::Vec(x) => Type::Vec(Box::new(sub(x))),
        Type::Option(x) => Type::Option(Box::new(sub(x))),
        Type::Reference(x) => Type::Reference(Box::new(sub(x))),
        Type::MutableReference(x) => Type::MutableReference(Box::new(sub(x))),
        Type::Array(x, n) => Type::Array(Box::new(sub(x)), *n),
        Type::Result(a, b) => Type::Result(Box::new(sub(a)), Box::new(sub(b))),
        Type::Tuple(xs) => Type::Tuple(xs.iter().map(sub).collect()),
        other => other.clone(),
    }
}
