//! What the files of a program declare, by name: parameter, field and return types, constants and aliases.

use crate::check::dep_sources::DepSource;
use crate::check::front::Parsed;
use crate::parser::{EnumVariantData, Expression, FunctionDecl, Item, Parameter, Type};
use std::collections::{HashMap, HashSet};

#[derive(Clone, PartialEq)]
pub(super) struct Sig {
    /// Without `self`.
    pub params: Vec<Type>,
    pub ret: Option<Type>,
    /// Type parameters of the function and of its `impl`.
    pub generics: Vec<String>,
}

pub(super) type Fields = Vec<(String, Type)>;

/// Declarations of one name, each with the file it is in.
type Named<T> = Vec<(String, T)>;

#[derive(Default)]
pub(super) struct Decls<'p> {
    functions: HashMap<String, Named<Sig>>,
    methods: HashMap<(String, String), Named<Sig>>,
    structs: HashMap<String, Named<Fields>>,
    /// The type parameters of a struct.
    parameters: HashMap<String, Named<Vec<String>>>,
    variants: HashMap<(String, String), Named<Fields>>,
    constants: HashMap<String, Named<(Type, Option<&'p Expression<'static>>)>>,
    aliases: HashMap<String, Named<Type>>,
    /// The program's own modules, by file and directory name.
    modules: HashSet<String>,
    /// The Windjammer packages the program depends on, by the name it imports them under, and what they declare.
    packages: HashSet<String>,
    pub dependencies: Option<Box<Decls<'p>>>,
}

/// The declaration a file means: its own, or the project's when every file that declares the name declares the same.
/// Two different declarations elsewhere leave the name unknown.
fn meant<'d, T: PartialEq>(all: Option<&'d Named<T>>, file: &str) -> Option<&'d T> {
    let all = all?;
    let own: Vec<&T> = all
        .iter()
        .filter(|(f, _)| f == file)
        .map(|(_, d)| d)
        .collect();
    let candidates = if own.is_empty() {
        all.iter().map(|(_, d)| d).collect()
    } else {
        own
    };
    let (first, rest) = candidates.split_first()?;
    rest.iter().all(|d| d == first).then_some(*first)
}

/// The declaration a type's name means where nothing says which package it is from: both sides must agree.
fn agreed<'d, T: PartialEq>(
    own: Option<&'d Named<T>>,
    dependency: Option<&'d Named<T>>,
    file: &str,
) -> Option<&'d T> {
    let (Some(ours), Some(theirs)) = (own, dependency) else {
        return meant(own.or(dependency), file);
    };
    let ours_here = ours.iter().any(|(f, _)| f == file);
    let (a, b) = (meant(Some(ours), file)?, meant(Some(theirs), file));
    (ours_here || b == Some(a)).then_some(a)
}

pub(super) fn leaf(name: &str) -> &str {
    crate::type_classification::type_name_leaf(name)
}

/// One spelling for each container (`Vec<T>` is also written as a parameterized type).
pub(super) fn norm(t: &Type) -> Type {
    let boxed = |t: &Type| Box::new(norm(t));
    match t {
        Type::Parameterized(name, args) => match (name.as_str(), args.as_slice()) {
            ("Vec", [item]) => Type::Vec(boxed(item)),
            ("Option", [item]) => Type::Option(boxed(item)),
            ("Result", [ok, err]) => Type::Result(boxed(ok), boxed(err)),
            _ => Type::Parameterized(name.clone(), args.iter().map(norm).collect()),
        },
        Type::Vec(item) => Type::Vec(boxed(item)),
        Type::Array(item, len) => Type::Array(boxed(item), *len),
        Type::Option(item) => Type::Option(boxed(item)),
        Type::Result(ok, err) => Type::Result(boxed(ok), boxed(err)),
        Type::Reference(inner) => Type::Reference(boxed(inner)),
        Type::MutableReference(inner) => Type::MutableReference(boxed(inner)),
        Type::Tuple(items) => Type::Tuple(items.iter().map(norm).collect()),
        t => t.clone(),
    }
}

fn signature(params: &[Parameter<'_>], ret: Option<&Type>, generics: Vec<String>) -> Sig {
    let params = params
        .iter()
        .filter(|p| p.name != "self")
        .map(|p| norm(&p.type_))
        .collect();
    Sig {
        params,
        ret: ret.map(norm),
        generics,
    }
}

fn function(f: &FunctionDecl<'_>, mut generics: Vec<String>) -> Sig {
    generics.extend(f.type_params.iter().map(|t| t.name.clone()));
    signature(&f.parameters, f.return_type.as_ref(), generics)
}

fn numbered(types: &[Type]) -> Fields {
    types
        .iter()
        .enumerate()
        .map(|(i, t)| (i.to_string(), norm(t)))
        .collect()
}

impl<'p> Decls<'p> {
    pub fn of(files: &[&'p Parsed], dependencies: &'p [DepSource]) -> Self {
        let mut decls = Self::default();
        for p in files {
            let path = std::path::Path::new(&p.file).with_extension("");
            decls.modules.extend(
                path.components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned()),
            );
            decls.add(&p.file, &p.program.items);
        }
        // what a package that does not parse declares is not known
        if !dependencies.is_empty() && dependencies.iter().all(|d| d.complete) {
            let mut theirs = Self::default();
            for f in dependencies.iter().flat_map(|d| &d.files) {
                theirs.add(&f.file.to_string_lossy(), &f.program.items);
            }
            decls.packages = dependencies.iter().map(|d| d.name.clone()).collect();
            decls.dependencies = Some(Box::new(theirs));
        }
        decls
    }

    fn add(&mut self, file: &str, items: &'p [Item<'static>]) {
        fn put<K: std::hash::Hash + Eq, T>(
            map: &mut HashMap<K, Named<T>>,
            key: K,
            file: &str,
            value: T,
        ) {
            map.entry(key).or_default().push((file.to_string(), value));
        }
        for item in items {
            match item {
                Item::Function { decl, .. } => put(
                    &mut self.functions,
                    decl.name.clone(),
                    file,
                    function(decl, Vec::new()),
                ),
                Item::Struct { decl, .. } => {
                    let fields = match &decl.tuple_fields {
                        Some(types) => numbered(types),
                        None => decl
                            .fields
                            .iter()
                            .map(|f| (f.name.clone(), norm(&f.field_type)))
                            .collect(),
                    };
                    put(&mut self.structs, decl.name.clone(), file, fields);
                    let parameters = decl.type_params.iter().map(|t| t.name.clone()).collect();
                    put(&mut self.parameters, decl.name.clone(), file, parameters);
                }
                Item::Enum { decl, .. } => {
                    for v in &decl.variants {
                        let fields = match &v.data {
                            EnumVariantData::Unit => Vec::new(),
                            EnumVariantData::Tuple(types) => numbered(types),
                            EnumVariantData::Struct(fields) => {
                                fields.iter().map(|(n, t)| (n.clone(), norm(t))).collect()
                            }
                        };
                        put(
                            &mut self.variants,
                            (decl.name.clone(), v.name.clone()),
                            file,
                            fields,
                        );
                    }
                }
                Item::Impl { block, .. } => {
                    let generics: Vec<String> =
                        block.type_params.iter().map(|t| t.name.clone()).collect();
                    let owner = block.type_name.split('<').next().unwrap_or_default();
                    for f in &block.functions {
                        put(
                            &mut self.methods,
                            (leaf(owner).to_string(), f.name.clone()),
                            file,
                            function(f, generics.clone()),
                        );
                    }
                }
                Item::Trait { decl, .. } => {
                    for m in &decl.methods {
                        let sig = signature(&m.parameters, m.return_type.as_ref(), Vec::new());
                        put(
                            &mut self.methods,
                            (decl.name.clone(), m.name.clone()),
                            file,
                            sig,
                        );
                    }
                }
                Item::Const {
                    name, type_, value, ..
                } => put(
                    &mut self.constants,
                    name.clone(),
                    file,
                    (norm(type_), Some(*value)),
                ),
                Item::Static { name, type_, .. } => {
                    put(&mut self.constants, name.clone(), file, (norm(type_), None))
                }
                Item::TypeAlias { name, target, .. } => {
                    put(&mut self.aliases, name.clone(), file, norm(target))
                }
                Item::Mod { items, .. } => self.add(file, items),
                _ => {}
            }
        }
    }

    /// The names `items` import from other crates, and whether each is one of a Windjammer package the program depends
    /// on, under its own name: a declaration of this program is not what they mean.
    pub fn foreign(&self, items: &[Item<'_>]) -> HashMap<String, bool> {
        let mut out = HashMap::new();
        for item in items {
            let Item::Use { path, alias, .. } = item else {
                continue;
            };
            let first = path.first().map(String::as_str).unwrap_or_default();
            let own = matches!(first, "crate" | "self" | "super" | "std")
                || self.modules.contains(first) && !self.packages.contains(first);
            if !own {
                let last = alias
                    .as_deref()
                    .or(path.last().map(String::as_str))
                    .unwrap_or_default();
                for named in crate::check::std_calls::imported_names(last) {
                    let renamed = named.rsplit_once(" as ").map(|(_, new)| new);
                    let known =
                        self.packages.contains(first) && alias.is_none() && renamed.is_none();
                    out.insert(renamed.unwrap_or(named).trim().to_string(), known);
                }
            }
        }
        out
    }

    pub fn is_package(&self, name: &str) -> bool {
        self.packages.contains(name)
    }

    pub fn function(&self, name: &str, file: &str) -> Option<&Sig> {
        meant(self.functions.get(name), file)
    }

    pub fn method(&self, owner: &str, name: &str, file: &str) -> Option<&Sig> {
        let key = (owner.to_string(), name.to_string());
        agreed(
            self.methods.get(&key),
            self.dependencies.as_ref().and_then(|d| d.methods.get(&key)),
            file,
        )
    }

    pub fn fields(&self, name: &str, file: &str) -> Option<&Fields> {
        agreed(
            self.structs.get(name),
            self.dependencies.as_ref().and_then(|d| d.structs.get(name)),
            file,
        )
    }

    /// The type parameters of the struct `name`, in order.
    pub fn parameters(&self, name: &str, file: &str) -> &[String] {
        let theirs = self
            .dependencies
            .as_ref()
            .and_then(|d| d.parameters.get(name));
        agreed(self.parameters.get(name), theirs, file)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn variant(&self, owner: &str, name: &str, file: &str) -> Option<&Fields> {
        let key = (owner.to_string(), name.to_string());
        agreed(
            self.variants.get(&key),
            self.dependencies
                .as_ref()
                .and_then(|d| d.variants.get(&key)),
            file,
        )
    }

    /// `t`, or what it stands for when it names an alias.
    pub fn resolve(&self, t: Type, file: &str) -> Type {
        match &t {
            Type::Custom(name) => {
                let theirs = self
                    .dependencies
                    .as_ref()
                    .and_then(|d| d.aliases.get(leaf(name)));
                agreed(self.aliases.get(leaf(name)), theirs, file)
                    .cloned()
                    .unwrap_or(t)
            }
            _ => t,
        }
    }

    pub fn constant_type(&self, name: &str, file: &str) -> Option<Type> {
        self.constant(name, file).map(|(t, _)| t)
    }

    fn constant(&self, name: &str, file: &str) -> Option<(Type, Option<&'p Expression<'static>>)> {
        let all = self.constants.get(leaf(name))?;
        let own: Vec<_> = all.iter().filter(|(f, _)| f == file).collect();
        match (own.as_slice(), all.as_slice()) {
            ([(_, c)], _) | ([], [(_, c)]) => Some(c.clone()),
            _ => None,
        }
    }

    /// The value of a `const`, through the constants it is made of.
    pub fn constant_value(&self, name: &str, file: &str) -> Option<i128> {
        self.value_within(name, file, 16)
    }

    fn value_within(&self, name: &str, file: &str, depth: usize) -> Option<i128> {
        let (_, value) = self.constant(name, file)?;
        let depth = depth.checked_sub(1)?;
        crate::type_inference::int_values::constant(value?, &|n| self.value_within(n, file, depth))
    }
}
