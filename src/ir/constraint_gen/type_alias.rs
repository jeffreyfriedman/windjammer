//! `type` aliases are synonyms (SPEC-ITEM-006, ADR-0051 D3): the one depth-bounded resolver the numeric solver and
//! float inference share. Each alias is registered under its module-qualified path (`units::Meters`; a crate-root
//! alias under its bare name), so two modules may each declare a `Speed`. A written path (bare `Meters`, qualified
//! `units::Meters` or `crate::units::Meters`, or the parser's `Associated("Units", "Meters")`) resolves against the
//! scope it is written in, the way `use` paths resolve (`struct_field_registry::resolve_use_path_to_qualified_key`):
//! the current module first, then the file's `use` imports, then the crate root.

use std::collections::HashMap;

use crate::analyzer::AnalyzedFunction;
use crate::parser::Type;

/// Aliases by module-qualified path: (the alias's generic parameters, its target).
pub(crate) type AliasRegistry = HashMap<String, (Vec<String>, Type)>;

/// Where a written type is read.
#[derive(Clone, Copy)]
pub(crate) struct AliasScope<'s> {
    /// The module the type is written in, keyed the way its registry keys aliases (empty at the crate root).
    pub module: &'s [String],
    /// The file's `use` imports: bare name -> the path it names (`parser::use_imports::imported_paths`).
    pub imports: &'s HashMap<String, String>,
}

impl<'s> AliasScope<'s> {
    /// The scope of a function body: its inline module path and its file's imports (the analyzer keys aliases by the
    /// inline module path, the identity `AnalyzedFunction::module_path` carries).
    pub(crate) fn of_function(analyzed: &'s AnalyzedFunction<'_>) -> Self {
        Self {
            module: &analyzed.module_path,
            imports: analyzed.imported_paths.as_ref(),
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

/// The registered alias a written path names, with its registry key.
fn resolve_alias<'r>(
    written: &str,
    aliases: &'r AliasRegistry,
    scope: AliasScope<'_>,
) -> Option<(&'r str, &'r (Vec<String>, Type))> {
    let by_scope = candidate_paths(written, scope)
        .into_iter()
        .find_map(|path| aliases.get_key_value(&path).map(|(k, v)| (k.as_str(), v)));
    by_scope.or_else(|| {
        if written.contains("::") {
            None
        } else {
            declared_once(written, aliases)
        }
    })
}

/// The registry keys a written path may name in `scope`, most specific first. `crate::`, `self::` and `super::`
/// anchor the path; otherwise it is relative to the current module, then (its first segment) an import, then the
/// crate root.
fn candidate_paths(written: &str, scope: AliasScope<'_>) -> Vec<String> {
    let segs: Vec<&str> = written.split("::").collect();
    let under = |prefix: &[String], rest: &[&str]| -> String {
        prefix
            .iter()
            .map(String::as_str)
            .chain(rest.iter().copied())
            .collect::<Vec<_>>()
            .join("::")
    };
    match segs[0] {
        "crate" => vec![segs[1..].join("::")],
        "self" => vec![under(scope.module, &segs[1..])],
        "super" => {
            let ups = segs.iter().take_while(|s| **s == "super").count();
            let parent = &scope.module[..scope.module.len().saturating_sub(ups)];
            vec![under(parent, &segs[ups..])]
        }
        first => {
            let mut out = vec![under(scope.module, &segs)];
            // `use crate::units::Meters` binds `Meters`; `use crate::geo::units` binds `units` in `units::Meters`.
            if let Some(path) = scope.imports.get(first) {
                let imported: Vec<&str> =
                    path.split("::").chain(segs[1..].iter().copied()).collect();
                let no_imports = HashMap::new();
                out.extend(candidate_paths(
                    &imported.join("::"),
                    AliasScope {
                        module: scope.module,
                        imports: &no_imports,
                    },
                ));
            }
            if !scope.module.is_empty() {
                out.push(segs.join("::"));
            }
            out
        }
    }
}

/// A bare name no scope candidate reaches (a field or formal declared in another module, read where the struct or
/// function is used): the alias declared under that name, when exactly one module declares one. This is the struct
/// registry's `defining_paths` rule, decided by the declarations; two declarations are ambiguous and resolve to none.
fn declared_once<'r>(
    name: &str,
    aliases: &'r AliasRegistry,
) -> Option<(&'r str, &'r (Vec<String>, Type))> {
    let mut declared = aliases
        .iter()
        .filter(|(key, _)| key.rsplit("::").next() == Some(name));
    let (key, alias) = declared.next()?;
    declared.next().is_none().then_some((key.as_str(), alias))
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
