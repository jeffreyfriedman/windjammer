//! Project-wide symbol index: structs, functions and the names each file brings into scope.

use super::visit::{walk_block, Visitor};
use crate::parser::{FunctionDecl, ImplBlock, Item, Program, Statement, Type};
use crate::resolve::{Collected, DefId, DefKind, Found};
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
    /// Project traits, keyed by declaration: two modules may each declare a trait of one name (`audio::Port` and
    /// `ports::Port`), and each keeps its own methods, required methods and supertraits.
    traits: HashMap<DefId, TraitInfo>,
    /// Trait name -> every project declaration of that name.
    trait_names: HashMap<String, Vec<DefId>>,
    /// Impl block (by address) -> the trait declaration it implements, as the resolver resolves the written name
    /// (bare, qualified or renamed by `use .. as`) through the block's module scope.
    impl_traits: HashMap<usize, DefId>,
    /// Struct/enum name -> the traits it declares: listed in `@derive(..)` / `@auto(..)` or implemented in an
    /// `impl Trait for Type` block (last path segment, as written).
    pub declared_traits: HashMap<String, HashSet<String>>,
    /// Struct/enum name -> the project traits (by declaration) it derives or implements.
    implemented: HashMap<String, HashSet<DefId>>,
    /// Project traits with a blanket implementation (`impl<T> Trait for T`): every type may have them.
    blanket_traits: HashSet<DefId>,
    /// Enum -> variant names (only enums declared once).
    pub variants: HashMap<String, Vec<String>>,
    /// Types with a `Display` impl (usable in `${x}`).
    pub display: HashSet<String>,
    /// Every generic parameter / associated type name declared anywhere in the project.
    pub generic_names: HashSet<String>,
    /// Types read from declarations (`None` in a bare index: nothing is judged by declared types then).
    pub declared: Option<super::declared::Declared>,
}

/// One project trait declaration.
struct TraitInfo {
    /// Its module path and name (`audio::Port`): how a diagnostic names it when another module declares the name too.
    path: String,
    methods: Vec<String>,
    /// Methods without a default body (an impl must define them).
    required: Vec<String>,
    supertraits: Vec<TraitRef>,
}

/// A trait named in a bound or a supertrait list.
#[derive(Clone)]
enum TraitRef {
    /// The project trait the name resolves to through the scope it is written in.
    Decl(DefId),
    /// A name with no scope to resolve it in, or one that resolves outside the program (std), as written.
    Written(String),
}

/// The address of an impl block: the identity the resolver and the index share for it.
fn block_addr(block: &ImplBlock<'_>) -> usize {
    block as *const ImplBlock<'_> as usize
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
#[derive(Default, Clone)]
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
    /// The index of `programs`; `resolved` is the name resolution of the same programs, from which every trait
    /// declaration and the trait of every impl block are read by identity.
    pub fn build(programs: &[&Program<'_>], resolved: &Collected<'_>) -> Self {
        let mut idx = Index::default();
        idx.collect_traits(resolved);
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
            || self.traits.values().any(|t| t.methods.iter().any(|x| x == name))
            || self.structs.values().flatten().any(|s| s.fields.iter().any(|(f, _)| f == name))
            || self.fns.contains_key(name)
    }

    /// The methods a value of a type parameter has through its bounds (`T: Ord + Display`), with the supertraits of
    /// project traits. `None` when a bound is a trait this index does not know (its methods are unknown).
    pub fn bound_methods(&self, bounds: &[String]) -> Option<HashSet<String>> {
        let mut out = HashSet::new();
        let mut todo: Vec<TraitRef> = bounds.iter().map(|b| TraitRef::Written(b.clone())).collect();
        let mut seen = HashSet::new();
        while let Some(r) = todo.pop() {
            let id = match r {
                TraitRef::Decl(id) => id,
                TraitRef::Written(b) => {
                    let b = b.trim();
                    if b.is_empty() || b.starts_with('\'') || b.starts_with('?') {
                        continue;
                    }
                    let base = trait_base(b);
                    if !self.trait_names.contains_key(base) {
                        let (_, ms) = STD_TRAIT_METHODS.iter().find(|(n, _)| *n == base)?;
                        out.extend(ms.iter().map(|m| m.to_string()));
                        continue;
                    }
                    // a project trait name: judged only when one module declares it
                    self.trait_named(base)?
                }
            };
            if !seen.insert(id) {
                continue;
            }
            let t = self.traits.get(&id)?;
            out.extend(t.methods.iter().cloned());
            todo.extend(t.supertraits.iter().cloned());
        }
        Some(out)
    }

    /// Whether a value of project type `ty` satisfies the bound `b`, judged only when the answer is a declaration
    /// fact: `Some(false)` for a project trait or a declared-only std trait (`Ord`) that `ty` neither derives nor
    /// implements; `None` (not judged) for other bounds, blanket-implemented traits and types with opaque impls.
    pub fn satisfies(&self, ty: &str, b: &str) -> Option<bool> {
        let base = trait_base(b);
        if self.opaque_impls.contains(ty) || !(self.structs.contains_key(ty) || self.enums.contains(ty)) {
            return None;
        }
        if self.trait_names.contains_key(base) {
            // a project trait: judged only when one module declares the name
            let id = self.trait_named(base)?;
            if self.blanket_traits.contains(&id) {
                return None;
            }
            return Some(self.implemented.get(ty).is_some_and(|ts| ts.contains(&id)));
        }
        if !DECLARED_ONLY_STD_TRAITS.contains(&base) {
            return None;
        }
        Some(self.declared_traits.get(ty).is_some_and(|ts| ts.contains(base)))
    }

    /// The one project trait declaration of this name (the last segment of a bound or trait path). `None` when no
    /// module or several modules declare it: with no scope to resolve the name in, an ambiguous name is not judged.
    fn trait_named(&self, name: &str) -> Option<DefId> {
        match self.trait_names.get(trait_base(name))?.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    }

    /// The project trait an impl block implements: the declaration the resolver resolved its written name to through
    /// the block's module scope, else the only declaration of that name. `None` for std and unknown traits, and for
    /// a name several modules declare that the scope does not resolve.
    pub fn impl_trait(&self, block: &ImplBlock<'_>) -> Option<DefId> {
        self.impl_traits.get(&block_addr(block)).copied().or_else(|| self.trait_named(block.trait_name.as_deref()?))
    }

    /// The required methods (no default body) of the project trait an impl block implements (`impl_trait`).
    pub fn required_items(&self, block: &ImplBlock<'_>) -> Option<&[String]> {
        self.traits.get(&self.impl_trait(block)?).map(|t| t.required.as_slice())
    }

    /// Traits (project or std) that declare a method of this name, sorted: what a bound would need to name.
    pub fn traits_declaring(&self, method: &str) -> Vec<String> {
        // a name several modules declare is spelled with its module path (`audio::Port`)
        let mut v: Vec<String> = self
            .traits
            .values()
            .filter(|t| t.methods.iter().any(|m| m == method))
            .map(|t| {
                let name = trait_base(&t.path);
                if self.trait_names.get(name).is_some_and(|ds| ds.len() > 1) { t.path.clone() } else { name.to_string() }
            })
            .collect();
        v.extend(STD_TRAIT_METHODS.iter().filter(|(_, ms)| ms.contains(&method)).map(|(t, _)| t.to_string()));
        v.sort();
        v.dedup();
        v
    }

    /// Every project trait declaration, keyed by its identity, and the trait of every impl block, both as the resolver
    /// found them. A supertrait is resolved in the trait's own module.
    fn collect_traits(&mut self, c: &Collected<'_>) {
        for (&id, decl) in &c.trait_decls {
            let def = c.defs.get(id);
            let supertraits = decl
                .supertraits
                .iter()
                .map(|s| resolved_trait(c, def.module, s).map_or_else(|| TraitRef::Written(s.clone()), TraitRef::Decl))
                .collect();
            let info = TraitInfo {
                path: def.path.clone(),
                methods: decl.methods.iter().map(|m| m.name.clone()).collect(),
                required: decl.methods.iter().filter(|m| m.body.is_none()).map(|m| m.name.clone()).collect(),
                supertraits,
            };
            self.traits.insert(id, info);
            self.trait_names.entry(decl.name.clone()).or_default().push(id);
        }
        for i in &c.impls {
            if let Some(t) = i.trait_def {
                self.impl_traits.insert(block_addr(i.block), t);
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
            if !blanket {
                self.declared_traits.entry(ty.clone()).or_default().insert(tr.to_string());
            }
            if tr == "Display" {
                self.display.insert(ty.clone());
            }
            if let Some(id) = self.impl_trait(block) {
                if blanket {
                    self.blanket_traits.insert(id);
                } else {
                    self.implemented.entry(ty.clone()).or_default().insert(id);
                }
                names.extend(self.traits.get(&id).into_iter().flat_map(|t| t.methods.iter().cloned()));
            } else if self.trait_names.contains_key(tr) {
                // a name several modules declare that the block's scope does not resolve: its methods are unknown
                if !blanket {
                    self.opaque_impls.insert(ty.clone());
                }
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
                        let ms: Vec<String> = if let Some(id) = self.trait_named(&tr) {
                            self.implemented.entry(decl.name.clone()).or_default().insert(id);
                            self.traits.get(&id).map(|t| t.methods.clone()).unwrap_or_default()
                        } else if self.trait_names.contains_key(&tr) {
                            // a name several modules declare: which one is derived is not known here
                            self.opaque_impls.insert(decl.name.clone());
                            continue;
                        } else if let Some((_, ms)) = STD_TRAIT_METHODS.iter().find(|(n, _)| *n == tr) {
                            ms.iter().map(|m| m.to_string()).collect()
                        } else {
                            continue;
                        };
                        self.methods.entry(decl.name.clone()).or_default().extend(ms);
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
                    // `@derive(PartialOrd)` on an enum: the traits it lists are declared, as for a struct
                    for tr in &decl.derives {
                        self.declared_traits.entry(decl.name.clone()).or_default().insert(trait_base(tr).to_string());
                    }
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

/// The project trait `written` (`Port`, `ports::Port`, `Into<String>`) names in `module`'s scope, when it names one.
fn resolved_trait(c: &Collected<'_>, module: DefId, written: &str) -> Option<DefId> {
    let path = written.split(['<', '(']).next().unwrap_or(written).trim();
    let segs: Vec<String> = path.split("::").map(str::to_string).collect();
    match c.resolve_type_path(module, &segs).as_slice() {
        [Found::Def(d)] if c.defs.get(*d).kind == DefKind::Trait => Some(*d),
        _ => None,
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
                Item::Use { path, alias, .. } => self.import(path, alias.as_deref()),
                Item::Struct { decl, .. } => {
                    self.values.insert(decl.name.clone());
                }
                _ => {}
            }
        }
    }

    /// The names of a file and of the `use`s written in one function body (in any of its blocks), which are visible in no
    /// other function. `None` when the body imports nothing.
    pub fn with_body(&self, body: &[&Statement<'_>]) -> Option<Self> {
        struct Imports(Vec<(Vec<String>, Option<String>)>);
        impl Visitor for Imports {
            fn stmt(&mut self, s: &Statement<'_>) {
                if let Statement::Use { path, alias, .. } = s {
                    self.0.push((path.clone(), alias.clone()));
                }
            }
        }
        let mut found = Imports(Vec::new());
        walk_block(&mut found, body);
        let mut names = (!found.0.is_empty()).then(|| self.clone())?;
        for (path, alias) in &found.0 {
            names.import(path, alias.as_deref());
        }
        Some(names)
    }

    fn import(&mut self, path: &[String], alias: Option<&str>) {
        if path.iter().any(|s| s.contains('*')) {
            self.glob = true;
        }
        let first = path.first().map(String::as_str).unwrap_or("");
        if !(first.starts_with("std") || first.starts_with('.') || matches!(first, "crate" | "self" | "super")) {
            self.external = true;
        }
        let leaf = alias.or(path.last().map(String::as_str)).unwrap_or("");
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
            self.imported.insert(a.to_string());
        }
    }

    pub fn has_value(&self, name: &str) -> bool {
        self.values.contains(name) || self.imported.contains(name)
    }
}
