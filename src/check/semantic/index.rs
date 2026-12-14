//! Project-wide symbol index: structs, functions and the names each file brings into scope.

use crate::parser::{FunctionDecl, Item, Program, Type};
use std::collections::{HashMap, HashSet};

pub struct StructInfo {
    pub fields: Vec<(String, Type)>,
    pub is_tuple: bool,
    /// Generic structs are skipped by type-level checks (type parameters are not tracked).
    pub generic: bool,
}

pub struct FnInfo {
    pub params: Vec<Type>,
    pub ret: Option<Type>,
    pub generic: bool,
    /// The declaration has a `self` receiver (`params` never lists it).
    pub has_self: bool,
    /// Per parameter: the bounds of its type when that type is one of the function's type parameters
    /// (`fn lo<T: Ord>(a: T)` gives `["Ord"]` for `a`), from `<..>` lists and `where` clauses.
    pub bounds: Vec<Vec<String>>,
}

#[derive(Default)]
pub struct Index {
    pub structs: HashMap<String, Vec<StructInfo>>,
    pub fns: HashMap<String, Vec<FnInfo>>,
    /// Every user-declared type-like name (struct, enum, trait, alias, bound).
    pub types: HashSet<String>,
    /// Struct/enum name -> methods available on it (inherent, project-trait and known std-trait impls).
    pub methods: HashMap<String, HashSet<String>>,
    /// (type, method) -> signatures of the methods an `impl` of a concrete type declares (one entry per impl).
    pub method_sigs: HashMap<(String, String), Vec<FnInfo>>,
    /// Types with an impl of a trait this index does not know (its methods are unknown).
    pub opaque_impls: HashSet<String>,
    /// Methods every type may have through blanket `impl<T> Trait for T` impls.
    pub blanket_methods: HashSet<String>,
    /// Enum names (method checks apply to them too).
    pub enums: HashSet<String>,
    traits: HashMap<String, Vec<String>>,
    /// Struct/enum name -> the traits it declares: listed in `@derive(..)` / `@auto(..)` or implemented in an
    /// `impl Trait for Type` block (last path segment).
    pub declared_traits: HashMap<String, HashSet<String>>,
    /// Traits with a blanket implementation (`impl<T> Trait for T`): every type may have them.
    pub blanket_traits: HashSet<String>,
    /// Project trait -> its supertraits (`trait Ranked: Ord`), as written.
    supertraits: HashMap<String, Vec<String>>,
    /// Project trait -> methods without a default body (an impl must define them).
    pub required: HashMap<String, Vec<String>>,
    /// Enum -> variant names (only enums declared once).
    pub variants: HashMap<String, Vec<String>>,
    /// Types with a `Display` impl (usable in `${x}`).
    pub display: HashSet<String>,
    /// Every generic parameter / associated type name declared anywhere in the project.
    pub generic_names: HashSet<String>,
    /// Types read from declarations (`None` in a bare index: nothing is judged by declared types then).
    pub declared: Option<super::declared::Declared>,
}

/// Methods of std traits commonly implemented by hand, plus those every value has.
const STD_TRAIT_METHODS: &[(&str, &[&str])] = &[
    ("Display", &["fmt", "to_string"]),
    ("Debug", &["fmt"]),
    ("Clone", &["clone", "clone_from"]),
    ("Copy", &[]),
    ("PartialEq", &["eq", "ne"]),
    ("Eq", &[]),
    ("PartialOrd", &["partial_cmp", "lt", "le", "gt", "ge"]),
    ("Ord", &["cmp", "max", "min", "clamp"]),
    ("Hash", &["hash"]),
    ("Default", &["default"]),
    ("Drop", &["drop"]),
    ("Send", &[]),
    ("Sync", &[]),
    ("Sized", &[]),
    ("Unpin", &[]),
];

/// Standard traits a user type has only when it declares them (`@derive(Ord)` or `impl Ord for V`): the Rust backend
/// never infers them (it infers Debug, Clone, Copy, PartialEq, Eq, Hash and Default, `codegen/rust/trait_derivation.rs`).
pub const DECLARED_ONLY_STD_TRAITS: &[&str] = &["PartialOrd", "Ord"];

/// The last path segment of a bound or trait name, without its type arguments (`std::cmp::Ord`, `Into<String>`).
fn trait_base(b: &str) -> &str {
    let b = b.split(['<', '(']).next().unwrap_or(b).trim();
    b.rsplit("::").next().unwrap_or(b)
}

/// The traits a struct lists in `@derive(..)` / `@auto(..)` (the Rust backend reads the same list).
fn derived_traits(decl: &crate::parser::StructDecl<'_>) -> Vec<String> {
    use crate::parser::{DecoratorKind, Expression};
    fn walk(e: &Expression<'_>, out: &mut Vec<String>) {
        match e {
            Expression::Identifier { name, .. } => out.push(trait_base(name).to_string()),
            Expression::Tuple { elements, .. } => elements.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for d in decl.decorators.iter().filter(|d| d.is(DecoratorKind::Derive) || d.is(DecoratorKind::Auto)) {
        for (_, v) in &d.arguments {
            walk(v, &mut out);
        }
    }
    out
}

/// Names visible in one file without being declared in a function body.
#[derive(Default)]
pub struct FileNames {
    pub values: HashSet<String>,
    pub imported: HashSet<String>,
    pub glob: bool,
    /// The file imports a non-std crate or declares `extern` items: method names may come from
    /// types the checker cannot see.
    pub external: bool,
    /// Types imported from this crate (`use crate::channel::Channel`): checked alone, the file cannot see their
    /// declarations, so their methods are not known to be missing.
    pub crate_types: HashSet<String>,
    /// Names imported from another crate (`use wj_stats::median`): a project function of the same name is not it.
    pub foreign: HashSet<String>,
}

/// Std modules usable without an explicit `use` (auto-imported by the compiler).
const STD_NAMES: &[&str] = &[
    "std", "async", "cli", "collections", "compress", "compute", "config", "crypto", "csv", "db",
    "dialog", "encoding", "env", "fs", "http", "json", "jwt", "log", "map", "math", "mime", "net",
    "path", "process", "random", "regex", "runtime", "storage", "strings", "subprocess", "sync",
    "test", "testing", "time", "url", "uuid", "yaml", "stdout", "stderr", "stdin", "self", "super",
    "crate", "args", "ui",
];

pub fn is_std_name(n: &str) -> bool {
    STD_NAMES.contains(&n)
}

fn fn_info(d: &FunctionDecl<'_>) -> FnInfo {
    let params: Vec<Type> = d
        .parameters
        .iter()
        .filter(|p| p.name != "self")
        .map(|p| p.type_.clone())
        .collect();
    let mut generics: HashMap<&str, Vec<String>> = d.type_params.iter().map(|t| (t.name.as_str(), t.bounds.clone())).collect();
    for (n, bs) in &d.where_clause {
        if let Some(e) = generics.get_mut(n.as_str()) {
            e.extend(bs.iter().cloned());
        }
    }
    let bounds = params
        .iter()
        .map(|t| match t {
            Type::Generic(n) | Type::Custom(n) => generics.get(n.as_str()).cloned().unwrap_or_default(),
            _ => Vec::new(),
        })
        .collect();
    FnInfo {
        params,
        bounds,
        ret: d.return_type.clone(),
        generic: !d.type_params.is_empty() || d.parameters.iter().any(|p| p.pattern.is_some()),
        has_self: d.parameters.iter().any(|p| p.name == "self"),
    }
}

impl Index {
    pub fn build(programs: &[&Program<'_>]) -> Self {
        let mut idx = Index::default();
        for p in programs {
            idx.collect_traits(&p.items);
        }
        for p in programs {
            idx.add_items(&p.items);
        }
        let mut modules: Vec<String> = programs.iter().flat_map(|p| crate::check::std_calls::std_imports(&p.items).into_values()).collect();
        modules.sort();
        modules.dedup();
        idx.declared = Some(super::declared::Declared::load(modules.iter().map(String::as_str)));
        idx
    }

    /// True when some type in the program declares a method, trait method or field of this name.
    pub fn declares_member(&self, name: &str) -> bool {
        self.methods.values().any(|m| m.contains(name))
            || self.blanket_methods.contains(name)
            || self.traits.values().any(|m| m.iter().any(|x| x == name))
            || self.structs.values().flatten().any(|s| s.fields.iter().any(|(f, _)| f == name))
            || self.fns.contains_key(name)
    }

    /// The methods a value of a type parameter has through its bounds (`T: Ord + Display`), with the supertraits of
    /// project traits. `None` when a bound is a trait this index does not know (its methods are unknown).
    pub fn bound_methods(&self, bounds: &[String]) -> Option<HashSet<String>> {
        let mut out = HashSet::new();
        let mut todo: Vec<String> = bounds.to_vec();
        let mut seen = HashSet::new();
        while let Some(b) = todo.pop() {
            let b = b.trim();
            if b.is_empty() || b.starts_with('\'') || b.starts_with('?') {
                continue;
            }
            let base = trait_base(b).to_string();
            if !seen.insert(base.clone()) {
                continue;
            }
            if let Some(ms) = self.traits.get(&base) {
                out.extend(ms.iter().cloned());
                todo.extend(self.supertraits.get(&base).into_iter().flatten().cloned());
            } else if let Some((_, ms)) = STD_TRAIT_METHODS.iter().find(|(n, _)| *n == base) {
                out.extend(ms.iter().map(|m| m.to_string()));
            } else {
                return None;
            }
        }
        Some(out)
    }

    /// Whether a value of project type `ty` satisfies the bound `b`, judged only when the answer is a declaration
    /// fact: `Some(false)` for a project trait or a declared-only std trait (`Ord`) that `ty` neither derives nor
    /// implements; `None` (not judged) for other bounds, blanket-implemented traits and types with opaque impls.
    pub fn satisfies(&self, ty: &str, b: &str) -> Option<bool> {
        let base = trait_base(b);
        let judged = (self.traits.contains_key(base) && !self.blanket_traits.contains(base)) || DECLARED_ONLY_STD_TRAITS.contains(&base);
        if !judged || self.opaque_impls.contains(ty) || !(self.structs.contains_key(ty) || self.enums.contains(ty)) {
            return None;
        }
        Some(self.declared_traits.get(ty).is_some_and(|ts| ts.contains(base)))
    }

    /// Traits (project or std) that declare a method of this name, sorted: what a bound would need to name.
    pub fn traits_declaring(&self, method: &str) -> Vec<String> {
        let mut v: Vec<String> = self.traits.iter().filter(|(_, ms)| ms.iter().any(|m| m == method)).map(|(t, _)| t.clone()).collect();
        v.extend(STD_TRAIT_METHODS.iter().filter(|(_, ms)| ms.contains(&method)).map(|(t, _)| t.to_string()));
        v.sort();
        v.dedup();
        v
    }

    fn collect_traits(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Trait { decl, .. } => {
                    // The index is keyed by name. Two modules may declare traits of one name (`audio::Port` and
                    // `ports::Port`); the entry then holds what is true of every declaration of the name: any method
                    // or supertrait one of them has (the checks that read those accept more), and only the methods
                    // that every one of them requires (an impl of either must define those).
                    let ms: Vec<String> = decl.methods.iter().map(|m| m.name.clone()).collect();
                    let req: Vec<String> = decl.methods.iter().filter(|m| m.body.is_none()).map(|m| m.name.clone()).collect();
                    match self.traits.get_mut(&decl.name) {
                        Some(have) => {
                            have.extend(ms.into_iter().filter(|m| !have.contains(m)).collect::<Vec<_>>());
                            if let Some(r) = self.required.get_mut(&decl.name) {
                                r.retain(|m| req.contains(m));
                            }
                            let sup = self.supertraits.entry(decl.name.clone()).or_default();
                            sup.extend(decl.supertraits.iter().filter(|t| !sup.contains(t)).cloned().collect::<Vec<_>>());
                        }
                        None => {
                            self.traits.insert(decl.name.clone(), ms);
                            self.required.insert(decl.name.clone(), req);
                            self.supertraits.insert(decl.name.clone(), decl.supertraits.clone());
                        }
                    }
                }
                Item::Mod { items, .. } => self.collect_traits(items),
                _ => {}
            }
        }
    }

    fn add_generics(&mut self, item: &Item<'_>) {
        let mut put = |tp: &[crate::parser::TypeParam]| {
            for t in tp {
                self.generic_names.insert(t.name.clone());
            }
        };
        match item {
            Item::Function { decl, .. } => put(&decl.type_params),
            Item::Struct { decl, .. } => put(&decl.type_params),
            Item::Enum { decl, .. } => put(&decl.type_params),
            Item::Impl { block, .. } => {
                put(&block.type_params);
                for f in &block.functions {
                    put(&f.type_params);
                }
                for a in &block.associated_types {
                    self.generic_names.insert(a.name.clone());
                }
            }
            Item::Trait { decl, .. } => {
                for g in &decl.generics {
                    self.generic_names.insert(g.clone());
                }
                for a in &decl.associated_types {
                    self.generic_names.insert(a.name.clone());
                }
            }
            _ => {}
        }
    }

    fn add_impl(&mut self, block: &crate::parser::ImplBlock<'_>) {
        let ty = block.type_name.split('<').next().unwrap_or("").trim().to_string();
        let blanket = block.type_params.iter().any(|t| t.name == ty);
        let mut names: Vec<String> = block.functions.iter().map(|f| f.name.clone()).collect();
        if let Some(tr) = &block.trait_name {
            let tr = trait_base(tr);
            if blanket {
                self.blanket_traits.insert(tr.to_string());
            } else {
                self.declared_traits.entry(ty.clone()).or_default().insert(tr.to_string());
            }
            if tr == "Display" {
                self.display.insert(ty.clone());
            }
            if let Some(ms) = self.traits.get(tr) {
                names.extend(ms.iter().cloned());
            } else if let Some((_, ms)) = STD_TRAIT_METHODS.iter().find(|(n, _)| *n == tr) {
                names.extend(ms.iter().map(|m| m.to_string()));
            } else if !blanket {
                self.opaque_impls.insert(ty.clone());
            }
        }
        if blanket {
            self.blanket_methods.extend(names);
        } else {
            for f in &block.functions {
                let mut info = fn_info(f);
                info.generic |= !block.type_params.is_empty();
                self.method_sigs.entry((ty.clone(), f.name.clone())).or_default().push(info);
            }
            self.methods.entry(ty).or_default().extend(names);
        }
    }

    fn add_items(&mut self, items: &[Item<'_>]) {
        for item in items {
            self.add_generics(item);
            match item {
                Item::Struct { decl, .. } => {
                    self.types.insert(decl.name.clone());
                    // `@derive(Ord)`: the derived trait's methods are the type's methods, as with an `impl Ord` block
                    for tr in derived_traits(decl) {
                        self.declared_traits.entry(decl.name.clone()).or_default().insert(tr.clone());
                        if let Some(ms) = self.traits.get(&tr).cloned().or_else(|| STD_TRAIT_METHODS.iter().find(|(n, _)| *n == tr).map(|(_, ms)| ms.iter().map(|m| m.to_string()).collect())) {
                            self.methods.entry(decl.name.clone()).or_default().extend(ms);
                        }
                    }
                    self.structs
                        .entry(decl.name.clone())
                        .or_default()
                        .push(StructInfo {
                            fields: decl
                                .fields
                                .iter()
                                .map(|f| (f.name.clone(), f.field_type.clone()))
                                .collect(),
                            is_tuple: decl.tuple_fields.is_some(),
                            generic: !decl.type_params.is_empty(),
                        });
                }
                Item::Enum { decl, .. } => {
                    self.types.insert(decl.name.clone());
                    if !self.enums.insert(decl.name.clone()) {
                        self.variants.remove(&decl.name);
                    } else {
                        let vs = decl.variants.iter().map(|v| v.name.clone()).collect();
                        self.variants.insert(decl.name.clone(), vs);
                    }
                }
                Item::Impl { block, .. } => self.add_impl(block),
                Item::Trait { decl, .. } => {
                    self.types.insert(decl.name.clone());
                }
                Item::TypeAlias { name, .. } | Item::BoundAlias { name, .. } => {
                    self.types.insert(name.clone());
                }
                Item::Function { decl, .. } => {
                    self.fns.entry(decl.name.clone()).or_default().push(fn_info(decl));
                }
                Item::Mod { items, .. } => self.add_items(items),
                _ => {}
            }
        }
    }
}

fn words(s: &str, into: &mut HashSet<String>) {
    let mut cur = String::new();
    for c in s.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() || c == '_' {
            cur.push(c);
        } else if !cur.is_empty() {
            into.insert(std::mem::take(&mut cur));
        }
    }
}

impl FileNames {
    pub fn collect(items: &[Item<'_>]) -> Self {
        let mut n = FileNames::default();
        n.add(items);
        n
    }

    fn add(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Function { decl, .. } => {
                    self.values.insert(decl.name.clone());
                    self.external |= decl.is_extern;
                }
                Item::Impl { block, .. } => self.external |= block.is_extern,
                Item::Const { name, .. } | Item::Static { name, .. } => {
                    self.values.insert(name.clone());
                }
                Item::ExternLet { name, .. } => {
                    self.values.insert(name.clone());
                }
                Item::Mod { name, items, .. } => {
                    self.values.insert(name.clone());
                    self.add(items);
                }
                Item::Use { path, alias, .. } => {
                    if path.iter().any(|s| s.contains('*')) {
                        self.glob = true;
                    }
                    let first = path.first().map(String::as_str).unwrap_or("");
                    if !(first.starts_with("std") || first.starts_with('.') || matches!(first, "crate" | "self" | "super")) {
                        self.external = true;
                    }
                    let leaf = alias.as_deref().or(path.last().map(String::as_str)).unwrap_or("");
                    if !(first.starts_with("std") || first.starts_with('.') || matches!(first, "crate" | "self" | "super")) {
                        self.foreign.insert(leaf.to_string());
                    }
                    if matches!(first, "crate" | "self" | "super") && leaf.starts_with(|c: char| c.is_uppercase()) {
                        self.crate_types.insert(leaf.to_string());
                    }
                    for seg in path {
                        words(seg, &mut self.imported);
                    }
                    if let Some(a) = alias {
                        self.imported.insert(a.clone());
                    }
                }
                Item::Struct { decl, .. } => {
                    self.values.insert(decl.name.clone());
                }
                _ => {}
            }
        }
    }

    pub fn has_value(&self, name: &str) -> bool {
        self.values.contains(name) || self.imported.contains(name)
    }
}
