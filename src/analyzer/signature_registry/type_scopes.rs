//! What a type name means in the module that wrote it, for the names that stand for more than one type in the program:
//! two modules declare one, or one module declares it and another imports a crate's type of that name.
//!
//! `geo::make_own` declares `-> Pair`; `main` has `use one::Pair`. The result is geo's `Pair`, and a caller that reads the
//! bare name in its own scope takes it for one's. Every reader of a declaration from another module (a function's result,
//! a field's type) asks here for the type as the declaring module means it: `geo::Pair` (C3: identity by declaration).
//! A name with one meaning means the same everywhere and is left as written.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::SignatureRegistry;
use crate::parser::{EnumVariantData, Item, Program, Type};

type FieldTypes = HashMap<String, HashMap<String, Type>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeScopes {
    /// Module path -> (colliding name in scope there -> the path of its declaration).
    meanings: BTreeMap<String, BTreeMap<String, String>>,
    /// The module of every type name with one declaration.
    owners: BTreeMap<String, String>,
    /// The variants with a payload of each colliding enum, by the path of its declaration.
    variants: BTreeMap<String, Vec<String>>,
    /// The inline modules of each file's module, by their path below it (`mod wide { .. }` in `a.wj`: `a` -> `wide`).
    inline: BTreeMap<String, Vec<String>>,
}

fn join(module: &str, name: &str) -> String {
    match (module, name) {
        ("", one) | (one, "") => one.to_string(),
        _ => format!("{module}::{name}"),
    }
}

/// Every module of a file (the file's own and its inline `mod` blocks) with its items.
fn modules<'p, 'a>(path: String, items: &'p [Item<'a>], out: &mut Vec<(String, &'p [Item<'a>])>) {
    for item in items {
        // `mod geo` without a body names another file, which is in the list itself
        if let Item::Mod { name, items, .. } = item {
            if !items.is_empty() {
                modules(join(&path, name), items, out);
            }
        }
    }
    out.push((path, items));
}

/// `written` as a path from the crate root, for a `use` in `module` (`crate::a::T`, `super::T`, `self::T`).
pub(crate) fn from_root(module: &str, written: &str) -> String {
    let mut base: Vec<&str> = module.split("::").filter(|s| !s.is_empty()).collect();
    let mut rest = written;
    if let Some(r) = rest.strip_prefix("crate::") {
        return r.to_string();
    }
    let mut relative = false;
    loop {
        if let Some(r) = rest.strip_prefix("self::") {
            rest = r;
        } else if let Some(r) = rest.strip_prefix("super::") {
            base.pop();
            rest = r;
        } else {
            break;
        }
        relative = true;
    }
    if relative { join(&base.join("::"), rest) } else { rest.to_string() }
}

impl TypeScopes {
    /// The scopes of a library: each file's module path and parsed program.
    pub fn of_library<'p, 'a: 'p>(files: impl Iterator<Item = (String, &'p Program<'a>)>) -> Self {
        let mut all = Vec::new();
        let mut inline: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (path, program) in files {
            let first = all.len();
            modules(path.clone(), &program.items, &mut all);
            let below = all[first..].iter().filter(|(m, _)| *m != path);
            let below: Vec<String> = below.map(|(m, _)| m[path.len()..].trim_start_matches(':').to_string()).collect();
            if !below.is_empty() {
                inline.insert(path, below);
            }
        }
        let mut declared: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (module, items) in &all {
            for item in *items {
                let name = match item {
                    Item::Struct { decl, .. } => &decl.name,
                    Item::Enum { decl, .. } => &decl.name,
                    _ => continue,
                };
                declared.entry(name).or_default().insert(module);
            }
        }
        let known: BTreeSet<&str> = all.iter().map(|(module, _)| module.as_str()).collect();
        // each module's imports: name -> path from the crate root (a path below the module itself is written without it)
        let imports: Vec<BTreeMap<String, String>> = all
            .iter()
            .map(|(module, items)| {
                let is_module = |p: &str| known.contains(join(module, p).as_str());
                let below = |p: &str| is_module(p) || p.rsplit_once("::").is_some_and(|(from, _)| is_module(from));
                crate::parser::use_imports::imported_paths(items)
                    .into_iter()
                    .map(|(name, path)| (name, if below(&path) { join(module, &path) } else { from_root(module, &path) }))
                    .collect()
            })
            .collect();
        let root_of = |path: &str| path.split("::").next().unwrap_or(path).to_string();
        let mut colliding: BTreeSet<&str> = declared.iter().filter(|(_, m)| m.len() > 1).map(|(n, _)| *n).collect();
        for (name, path) in imports.iter().flatten() {
            if let Some((declared_name, _)) = declared.get_key_value(name.as_str()) {
                let leaf = path.rsplit("::").next().unwrap_or(path);
                if leaf != name || !known.contains(root_of(path).as_str()) {
                    colliding.insert(declared_name);
                }
            }
        }
        if colliding.is_empty() {
            return Self::default();
        }
        let mut out = Self { inline, ..Self::default() };
        for (module, items) in &all {
            for item in *items {
                let Item::Enum { decl, .. } = item else { continue };
                if colliding.contains(decl.name.as_str()) {
                    let payloads = decl.variants.iter().filter(|v| matches!(v.data, EnumVariantData::Tuple(_)));
                    out.variants.insert(join(module, &decl.name), payloads.map(|v| v.name.clone()).collect());
                }
            }
        }
        // every colliding declaration below the module `base`, as a file writes it that calls `base` by `prefix`
        let below = |prefix: &str, base: &str, meaning: &mut BTreeMap<String, String>| {
            for name in &colliding {
                for module in &declared[*name] {
                    let rest = match module.strip_prefix(base) {
                        _ if base.is_empty() => module,
                        Some("") => "",
                        Some(rest) if rest.starts_with("::") => &rest[2..],
                        _ => continue,
                    };
                    let (written, path) = (join(&join(prefix, rest), name), join(module, name));
                    if written != path && written.contains("::") {
                        meaning.insert(written, path);
                    }
                }
            }
        };
        for (name, modules) in &declared {
            if let (1, Some(module)) = (modules.len(), modules.first()) {
                out.owners.insert(name.to_string(), module.to_string());
            }
        }
        for ((module, items), imports) in all.iter().zip(&imports) {
            let mut meaning = BTreeMap::new();
            below("crate", "", &mut meaning);
            if !module.is_empty() {
                below("super", module.rsplit_once("::").map_or("", |(parent, _)| parent), &mut meaning);
                below("", module, &mut meaning);
            }
            // a glob brings in what its module declares; a `use` by name and the module's own declaration win over it
            for item in *items {
                let Item::Use { path, .. } = item else { continue };
                let written = path.join("::");
                let Some(from) = written.strip_suffix("::*") else { continue };
                let from = from_root(module, from);
                below("", &from, &mut meaning);
                for name in colliding.iter().filter(|n| declared[**n].contains(from.as_str())) {
                    meaning.insert(name.to_string(), join(&from, name));
                }
            }
            for (name, path) in imports {
                let leaf = path.rsplit("::").next().unwrap_or(path);
                // std's own types keep the bare name the core surface knows them by
                if (colliding.contains(name.as_str()) || colliding.contains(leaf)) && !matches!(root_of(path).as_str(), "std" | "core" | "alloc") {
                    meaning.insert(name.clone(), path.clone());
                }
                // `use a::geo` or `use geo as g`: the types below that module, written `geo::Pair` or `g::Pair`
                below(name, path, &mut meaning);
            }
            for name in colliding.iter().filter(|n| declared[**n].contains(module.as_str())) {
                meaning.insert(name.to_string(), join(module, name));
            }
            if !meaning.is_empty() {
                out.meanings.insert(module.clone(), meaning);
            }
        }
        out
    }

    /// Every field type of a library table (`geo::Holder` -> field -> type) as the struct's own module means it.
    pub fn resolve_field_types(&self, fields: &mut FieldTypes) {
        for (key, field_types) in fields.iter_mut() {
            let Some(meaning) = key.rsplit_once("::").and_then(|(module, _)| self.meanings.get(module)) else { continue };
            for ty in field_types.values_mut() {
                *ty = named_by(meaning, ty.clone());
            }
        }
    }

    /// `ty`, a type written in the file whose module path is exactly `module`.
    pub fn as_written_in(&self, module: &str, ty: Type) -> Type {
        match self.meanings.get(module) {
            Some(meaning) => named_by(meaning, ty),
            None => ty,
        }
    }

    /// The colliding names in scope in the module `module` with their field types, and the payloads of their variants:
    /// what `Pair`, `geo::Pair` or `Kind::Num` reads there. The names of an inline module `wide` are listed below it
    /// (`wide::Pair` is what `Pair` reads inside `mod wide`).
    pub fn fields_in_scope(&self, module: &str, library: &FieldTypes) -> FieldTypes {
        let mut out = FieldTypes::new();
        let own = String::new();
        for inner in self.inline.get(module).into_iter().flatten().chain([&own]) {
            for (name, path) in self.meanings.get(&join(module, inner)).into_iter().flatten() {
                let variants = self.variants.get(path).into_iter().flatten().map(|v| (join(name, v), join(path, v)));
                for (written, declared) in variants.chain([(name.clone(), path.clone())]) {
                    if let Some(fields) = library.get(&declared) {
                        out.insert(join(inner, &written), fields.clone());
                    }
                }
            }
        }
        out
    }

    /// The module a path prefix names (`geo`, `a::geo`): that module, or the only one whose path ends with it.
    fn module(&self, written: &str) -> Option<&BTreeMap<String, String>> {
        let written = written.strip_prefix("crate::").unwrap_or(written);
        self.meanings.get(written).or_else(|| {
            let suffix = format!("::{written}");
            let mut hits = self.meanings.iter().filter(|(m, _)| m.ends_with(&suffix)).map(|(_, v)| v);
            hits.next().filter(|_| hits.next().is_none())
        })
    }

    /// `ty`, a type written in `module`, with every colliding name as the path of the declaration it means there.
    pub fn as_declared_in(&self, module: &str, ty: Type) -> Type {
        match self.module(module) {
            Some(meaning) => named_by(meaning, ty),
            None => ty,
        }
    }

    /// `ty`, a type written in the declaration at `path`: in the innermost module the path goes through.
    pub fn as_declared_at(&self, path: &str, ty: Type) -> Type {
        let mut module = path;
        while let Some((outer, _)) = module.rsplit_once("::") {
            if let Some(meaning) = self.module(outer) {
                return named_by(meaning, ty);
            }
            module = outer;
        }
        ty
    }

    /// [`Self::as_declared_at`] for a path written inside the inline module `inner` (`super::wide::make`).
    pub fn as_declared_from(&self, inner: &[String], path: &str, ty: Type) -> Type {
        self.as_declared_at(&from_root(&inner.join("::"), path), ty)
    }

    /// The module that declares the type `written` (`geo::Pair`, or a bare name only one module declares).
    pub fn module_of_type<'n>(&'n self, written: &'n str) -> Option<&'n str> {
        match written.rsplit_once("::") {
            Some((module, _)) => Some(module),
            None => self.owners.get(written).map(String::as_str),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.meanings.is_empty()
    }
}

fn named_by(meaning: &BTreeMap<String, String>, ty: Type) -> Type {
    let inner = |t: Box<Type>| Box::new(named_by(meaning, *t));
    let all = |ts: Vec<Type>| ts.into_iter().map(|t| named_by(meaning, t)).collect();
    match ty {
        Type::Custom(n) => Type::Custom(meaning.get(&n).cloned().unwrap_or(n)),
        Type::Parameterized(n, ts) => Type::Parameterized(meaning.get(&n).cloned().unwrap_or(n), all(ts)),
        Type::Vec(t) => Type::Vec(inner(t)),
        Type::Option(t) => Type::Option(inner(t)),
        Type::Array(t, n) => Type::Array(inner(t), n),
        Type::Reference(t) => Type::Reference(inner(t)),
        Type::MutableReference(t) => Type::MutableReference(inner(t)),
        Type::Result(a, b) => Type::Result(inner(a), inner(b)),
        Type::Tuple(ts) => Type::Tuple(all(ts)),
        other => other,
    }
}

impl SignatureRegistry {
    /// Record what the program's colliding type names mean in each module.
    pub fn set_type_scopes(&mut self, scopes: TypeScopes) {
        self.type_scopes = std::sync::Arc::new(scopes);
    }

    /// The program's type scopes (this layer or the first below it that has them).
    pub fn type_scopes(&self) -> Option<&TypeScopes> {
        self.layers().map(|r| r.type_scopes.as_ref()).find(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scopes(files: &[(&str, &str)]) -> TypeScopes {
        let programs: Vec<(String, &'static Program<'static>)> = files
            .iter()
            .map(|(path, src)| {
                let mut lexer = crate::lexer::Lexer::new(src);
                let parser = Box::leak(Box::new(crate::parser::Parser::new(lexer.tokenize_with_locations())));
                (path.to_string(), &*Box::leak(Box::new(parser.parse().expect("parse"))))
            })
            .collect();
        TypeScopes::of_library(programs.into_iter())
    }

    fn named(n: &str) -> Type {
        Type::Custom(n.to_string())
    }

    #[test]
    fn a_colliding_name_means_the_declaring_modules_type() {
        let s = scopes(&[
            ("one", "pub struct Pair { a: u32 }\n"),
            ("geo", "pub struct Pair { a: int }\npub struct Own { p: Pair }\n"),
            ("user", "use one::Pair\nuse geo::Pair as G\nfn f(p: Pair, g: G) {}\n"),
            ("all", "use crate::geo::*\nfn g(p: Pair) {}\n"),
            ("main", "mod one\nmod geo\nuse one::Pair\nfn main() {}\n"),
        ]);
        assert_eq!(s.as_declared_in("geo", named("Pair")), named("geo::Pair"));
        assert_eq!(s.as_declared_in("main", named("Pair")), named("one::Pair"));
        assert_eq!(s.as_declared_in("user", Type::Option(Box::new(named("Pair")))), Type::Option(Box::new(named("one::Pair"))));
        assert_eq!(s.as_declared_in("user", named("G")), named("geo::Pair"));
        assert_eq!(s.as_declared_in("all", named("Pair")), named("geo::Pair"), "through a glob");
        assert_eq!(s.as_declared_in("geo", named("Own")), named("Own"), "only one module declares it");
        assert_eq!(s.module_of_type("Own"), Some("geo"));
        assert_eq!(s.module_of_type("Pair"), None);
        assert_eq!(s.module_of_type("geo::Pair"), Some("geo"));
    }

    #[test]
    fn a_crates_type_beside_a_modules_own_is_a_collision() {
        let s = scopes(&[("geo", "pub struct Pair { a: int }\n"), ("", "use vs::Pair\nfn main() {}\n")]);
        assert_eq!(s.as_declared_in("geo", named("Pair")), named("geo::Pair"));
        assert_eq!(s.as_declared_in("", named("Pair")), named("vs::Pair"));
    }

    #[test]
    fn a_program_without_a_collision_has_no_scopes() {
        assert!(scopes(&[("one", "pub struct Pair { a: u32 }\n"), ("", "use one::Pair\nfn main() {}\n")]).is_empty());
    }

    #[test]
    fn a_type_written_through_a_module_is_that_modules() {
        let s = scopes(&[
            ("a::geo", "pub struct Pair { a: int }\npub enum Kind { Num(int), Off }\n"),
            ("one", "pub struct Pair { a: u32 }\npub enum Kind { Num(u32) }\n"),
            ("user", "use a::geo\nuse one as o\nuse a as b\nfn f() {}\n"),
            ("a::other", "fn f() {}\n"),
        ]);
        for written in ["geo::Pair", "b::geo::Pair", "crate::a::geo::Pair"] {
            assert_eq!(s.as_declared_in("user", named(written)), named("a::geo::Pair"));
        }
        assert_eq!(s.as_declared_in("user", named("o::Pair")), named("one::Pair"));
        assert_eq!(s.as_declared_in("a::other", named("super::geo::Pair")), named("a::geo::Pair"));
        assert_eq!(s.as_declared_in("user", named("super::one::Pair")), named("one::Pair"));
        let library: FieldTypes = [("a::geo::Kind::Num".to_string(), HashMap::from([("0".to_string(), Type::Int)]))].into();
        let fields = s.fields_in_scope("user", &library);
        assert_eq!(fields.keys().filter(|k| *k == "geo::Kind::Num").count(), 1);
        assert_eq!(fields.keys().filter(|k| *k == "o::Kind::Num").count(), 0);
    }

    #[test]
    fn relative_imports_name_the_same_declaration() {
        let s = scopes(&[
            ("a::one", "pub struct Pair { a: u32 }\n"),
            ("a::two", "use super::one::Pair\nfn f(p: Pair) {}\n"),
            ("b", "pub struct Pair { a: int }\n"),
        ]);
        assert_eq!(s.as_declared_in("a::two", named("Pair")), named("a::one::Pair"));
        assert_eq!(s.as_declared_in("two", named("Pair")), named("a::one::Pair"), "the only module of that name");
    }
}
