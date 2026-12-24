//! The program's own declarations as value types: what a field, a variant, a constant or a call of it has.

use super::signature::Signature;
use super::type_parameters::{open, Bindings};
use super::value_type::{opaque, Resolve, ValueType, Why};
use crate::parser::ast::core::{EnumVariantData, FunctionDecl, Item, Parameter, TraitMethod};
use crate::parser::ast::types::TypeParam;
use crate::parser::{Program, Type};
use std::collections::BTreeMap;

/// A declared struct, enum or variant payload: its type parameters and its fields (`0`, `1`, .. for positions).
#[derive(Debug, Clone, Default)]
pub struct Fields {
    pub generics: Vec<String>,
    pub fields: Vec<(String, ValueType)>,
}

impl Fields {
    /// The type `name` (or the enum of a variant) with its own parameters as arguments.
    fn whole(&self, name: &str) -> ValueType {
        let args = self.generics.iter().cloned().map(ValueType::Param);
        ValueType::User(name.to_string(), args.collect())
    }

    /// The type of field `name` in a value of type `ty`.
    pub(super) fn field(&self, ty: &ValueType, name: &str) -> Option<ValueType> {
        let args = match ty {
            ValueType::User(_, args) => args.clone(),
            other => vec![opaque(other.opaque().unwrap_or(Why::Unfixed)); self.generics.len()],
        };
        let bound: Bindings = self.generics.iter().cloned().zip(args).collect();
        self.slot(name).map(|t| t.substitute(&bound))
    }

    fn slot(&self, name: &str) -> Option<&ValueType> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    /// The signature that makes a value of `whole` from the fields called `given`, in that order.
    pub(super) fn literal<'n>(
        &self,
        whole: &str,
        given: impl Iterator<Item = &'n str>,
    ) -> Signature {
        let slot = |n| self.slot(n).cloned().unwrap_or(opaque(Why::Undeclared));
        Signature {
            generics: self.generics.clone(),
            receiver: None,
            receiver_params: Vec::new(),
            params: given.map(slot).collect(),
            result: self.whole(whole),
        }
    }

    /// What a variant's name is worth without a call: the value, or the function that makes it.
    pub(super) fn variant(&self, enum_name: &str, want: Option<&ValueType>) -> ValueType {
        let whole = self.whole(enum_name);
        let mut bound = open(&self.generics);
        if let Some(w) = want {
            whole.bind(w, &mut bound);
        }
        if self.fields.is_empty() {
            return whole.substitute(&bound);
        }
        let params = self.fields.iter().map(|(_, t)| t.substitute(&bound));
        ValueType::Function {
            params: params.collect(),
            result: Box::new(whole.substitute(&bound)),
        }
    }
}

#[derive(Debug, Default)]
pub struct Declarations {
    /// Declared types, with their number of type parameters.
    types: BTreeMap<String, usize>,
    aliases: BTreeMap<String, (Vec<String>, Type)>,
    associated: BTreeMap<String, Type>,
    structs: BTreeMap<String, Fields>,
    /// The payload of each `Enum::Variant`.
    variants: BTreeMap<String, Fields>,
    pub values: BTreeMap<String, ValueType>,
    functions: BTreeMap<String, Signature>,
    /// What each imported name stands for (`use std::fs` binds `fs`).
    imports: BTreeMap<String, Vec<String>>,
    modules: Vec<String>,
}

fn names(params: &[TypeParam]) -> Vec<String> {
    params.iter().map(|p| p.name.clone()).collect()
}

/// `impl Boxed<T>` names the type `Boxed`.
fn bare(name: &str) -> &str {
    name.split('<').next().unwrap_or(name).trim()
}

fn leaf(name: &str) -> &str {
    name.rsplit([':', '.']).next().unwrap_or(name)
}

impl Declarations {
    pub fn of(program: &Program<'_>) -> Declarations {
        let mut d = Declarations::default();
        d.collect_names(&program.items);
        d.collect_types(&program.items);
        d.collect_functions(&program.items);
        d
    }

    fn collect_names(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Struct { decl, .. } => {
                    self.types.insert(decl.name.clone(), decl.type_params.len());
                }
                Item::Enum { decl, .. } => {
                    self.types.insert(decl.name.clone(), decl.type_params.len());
                }
                Item::TypeAlias {
                    name,
                    type_params,
                    target,
                    ..
                } => drop(
                    self.aliases
                        .insert(name.clone(), (names(type_params), target.clone())),
                ),
                Item::Impl { block, .. } => {
                    for a in &block.associated_types {
                        if let Some(t) = &a.concrete_type {
                            self.associated.insert(
                                format!("{}::{}", bare(&block.type_name), a.name),
                                t.clone(),
                            );
                        }
                    }
                }
                Item::Use { path, alias, .. } => {
                    let bound = alias
                        .clone()
                        .or_else(|| path.last().cloned())
                        .unwrap_or_default();
                    self.imports.insert(bound, path.clone());
                }
                Item::Mod { name, items, .. } => {
                    self.modules.push(name.clone());
                    self.collect_names(items);
                }
                _ => {}
            }
        }
    }

    /// The value type `t` spells inside a declaration with type parameters `generics`, in `impl owner`.
    pub fn read(&self, t: &Type, generics: &[String], owner: Option<&ValueType>) -> ValueType {
        let resolve: &Resolve = &|name, args| self.resolve(name, args, generics, owner);
        ValueType::declared(t, resolve)
    }

    fn resolve(
        &self,
        name: &str,
        args: Vec<ValueType>,
        generics: &[String],
        owner: Option<&ValueType>,
    ) -> Option<ValueType> {
        if generics.iter().any(|g| g == name) {
            return Some(ValueType::Param(name.to_string()));
        }
        if name == "Self" {
            return owner.cloned();
        }
        if let Some(assoc) = name.strip_prefix("Self::") {
            let Some(ValueType::User(owner_name, _)) = owner else {
                return None;
            };
            let t = self.associated.get(&format!("{owner_name}::{assoc}"))?;
            return Some(self.read(t, generics, owner));
        }
        let name = leaf(name);
        if let Some((params, target)) = self.aliases.get(name) {
            let bound = params.iter().cloned().zip(args).collect();
            return Some(self.read(target, params, None).substitute(&bound));
        }
        if let Some(n) = self.types.get(name) {
            let mut args = args;
            args.resize(*n, ValueType::Opaque(Why::Unfixed));
            return Some(ValueType::User(name.to_string(), args));
        }
        // A type a std module declares: only its module knows it (a core type keeps its own surface).
        let from_std = self
            .imports
            .get(name)
            .is_some_and(|p| p.first().is_some_and(|m| m == "std"));
        let core = !matches!(
            ValueType::declared(
                &Type::Parameterized(name.to_string(), Vec::new()),
                &|_, _| None
            ),
            ValueType::Opaque(Why::Undeclared)
        );
        (from_std && !core).then_some(ValueType::Opaque(Why::StdModule))
    }

    fn collect_types(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Struct { decl, .. } => {
                    let generics = names(&decl.type_params);
                    let positions = decl
                        .tuple_fields
                        .iter()
                        .flatten()
                        .enumerate()
                        .map(|(i, t)| (i.to_string(), t));
                    let named = decl.fields.iter().map(|f| (f.name.clone(), &f.field_type));
                    let fields = named
                        .chain(positions)
                        .map(|(n, t)| (n, self.read(t, &generics, None)))
                        .collect();
                    self.structs
                        .insert(decl.name.clone(), Fields { generics, fields });
                }
                Item::Enum { decl, .. } => {
                    let generics = names(&decl.type_params);
                    for v in &decl.variants {
                        let fields = match &v.data {
                            EnumVariantData::Unit => Vec::new(),
                            EnumVariantData::Tuple(ts) => ts
                                .iter()
                                .enumerate()
                                .map(|(i, t)| (i.to_string(), self.read(t, &generics, None)))
                                .collect(),
                            EnumVariantData::Struct(fs) => fs
                                .iter()
                                .map(|(n, t)| (n.clone(), self.read(t, &generics, None)))
                                .collect(),
                        };
                        self.variants.insert(
                            format!("{}::{}", decl.name, v.name),
                            Fields {
                                generics: generics.clone(),
                                fields,
                            },
                        );
                    }
                }
                Item::Const { name, type_, .. }
                | Item::Static { name, type_, .. }
                | Item::ExternLet { name, type_, .. } => {
                    let t = self.read(type_, &[], None);
                    self.values.insert(name.clone(), t);
                }
                Item::Mod { items, .. } => self.collect_types(items),
                _ => {}
            }
        }
    }

    fn collect_functions(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Function { decl, .. } => self.add(
                    None,
                    &[],
                    &decl.name,
                    &names(&decl.type_params),
                    &decl.parameters,
                    &decl.return_type,
                ),
                Item::Impl { block, .. } => {
                    let generics = names(&block.type_params);
                    let owner = self.owner(&block.type_name, &generics);
                    for f in &block.functions {
                        self.add(
                            Some(&owner),
                            &generics,
                            &format!("{}::{}", bare(&block.type_name), f.name),
                            &names(&f.type_params),
                            &f.parameters,
                            &f.return_type,
                        );
                    }
                    // A default method of the trait is a method of every type that implements it.
                    let defaults: Vec<&TraitMethod> = match &block.trait_name {
                        Some(t) => items
                            .iter()
                            .filter_map(|i| match i {
                                Item::Trait { decl, .. } if decl.name == leaf(t) => {
                                    Some(&decl.methods)
                                }
                                _ => None,
                            })
                            .flatten()
                            .filter(|m| {
                                m.body.is_some()
                                    && !block.functions.iter().any(|f| f.name == m.name)
                            })
                            .collect(),
                        None => Vec::new(),
                    };
                    for m in defaults {
                        self.add(
                            Some(&owner),
                            &generics,
                            &format!("{}::{}", bare(&block.type_name), m.name),
                            &names(&m.type_params),
                            &m.parameters,
                            &m.return_type,
                        );
                    }
                }
                Item::Mod { items, .. } => self.collect_functions(items),
                _ => {}
            }
        }
    }

    /// The type an `impl` block is for.
    pub fn owner(&self, type_name: &str, generics: &[String]) -> ValueType {
        let name = bare(type_name);
        match self.types.get(name) {
            Some(n) => {
                let mut args: Vec<ValueType> = generics
                    .iter()
                    .take(*n)
                    .map(|g| ValueType::Param(g.clone()))
                    .collect();
                args.resize(*n, ValueType::Opaque(Why::Unfixed));
                ValueType::User(name.to_string(), args)
            }
            None => self.read(&Type::Custom(name.to_string()), generics, None),
        }
    }

    fn add(
        &mut self,
        owner: Option<&ValueType>,
        outer: &[String],
        name: &str,
        own: &[String],
        params: &[Parameter<'_>],
        result: &Option<Type>,
    ) {
        let generics: Vec<String> = outer.iter().chain(own).cloned().collect();
        let sig = Signature {
            receiver_params: Vec::new(),
            receiver: owner
                .filter(|_| params.iter().any(|p| p.name == "self"))
                .cloned(),
            params: params
                .iter()
                .filter(|p| p.name != "self")
                .map(|p| self.read(&p.type_, &generics, owner))
                .collect(),
            result: result
                .as_ref()
                .map_or(ValueType::Unit, |t| self.read(t, &generics, owner)),
            generics,
        };
        self.functions.insert(name.to_string(), sig);
    }

    /// The declared type an alias path starts with (`Kind::Line` for `type Kind = Shape` is `Shape::Line`).
    pub fn unaliased(&self, path: &str) -> String {
        let (head, rest) = path
            .split_once("::")
            .map_or((path, ""), |(h, _)| (h, &path[h.len()..]));
        match self.aliases.get(head).map(|(_, t)| self.read(t, &[], None)) {
            Some(ValueType::User(n, _)) => format!("{n}{rest}"),
            _ => path.to_string(),
        }
    }

    /// The fields of a struct by its name, or of a variant by `Enum::Variant`.
    pub fn fields(&self, name: &str) -> Option<&Fields> {
        self.structs
            .get(leaf(name))
            .filter(|_| !self.is_variant(name))
            .or_else(|| self.variant(name).map(|(_, f)| f))
    }

    fn is_variant(&self, name: &str) -> bool {
        self.variant(name).is_some()
    }

    /// The enum and payload a variant path names (`Shape::Circle`, `geometry::Shape::Circle`, or a bare `Circle`
    /// when one enum has it).
    pub fn variant(&self, path: &str) -> Option<(&str, &Fields)> {
        let path = path.replace('.', "::");
        let parts: Vec<&str> = path.split("::").collect();
        if let [.., e, v] = parts.as_slice() {
            let (key, fields) = self.variants.get_key_value(&format!("{e}::{v}"))?;
            return Some((key.split("::").next()?, fields));
        }
        let suffix = format!("::{path}");
        let mut all = self.variants.iter().filter(|(k, _)| k.ends_with(&suffix));
        match (all.next(), all.next()) {
            (Some((k, f)), None) => Some((k.split("::").next()?, f)),
            _ => None,
        }
    }

    /// A free function by name, or a method by `Type::method`, however far the path is qualified.
    pub fn function(&self, path: &str) -> Option<&Signature> {
        let parts: Vec<&str> = path.split("::").collect();
        let short = parts.len().saturating_sub(2);
        self.functions.get(&parts[short..].join("::")).or_else(|| {
            // `module::f`: the module is one of the program's own.
            let owner = parts.len().checked_sub(2).map(|i| parts[i]);
            let own_module = owner.is_none_or(|m| {
                self.modules.iter().any(|x| x == m) || matches!(m, "crate" | "self" | "super")
            });
            own_module.then(|| self.functions.get(leaf(path))).flatten()
        })
    }

    /// The signature that makes the variant or tuple struct `path` names.
    pub(super) fn constructor(&self, path: &str) -> Option<Signature> {
        let (made, f) = match self.variant(path) {
            Some((e, f)) => (e, f),
            None => (path.rsplit("::").next()?, self.fields(path)?),
        };
        Some(f.literal(made, f.fields.iter().map(|(n, _)| n.as_str())))
    }

    /// The result of the operator `method` that the user type `ty` implements.
    pub(super) fn operator(&self, ty: &ValueType, method: &str) -> ValueType {
        let ValueType::User(name, _) = ty else {
            return opaque(Why::NoRule);
        };
        match self.function(&format!("{name}::{method}")) {
            Some(sig) => {
                let mut bound = open(&sig.generics);
                if let Some(r) = &sig.receiver {
                    r.bind(ty, &mut bound);
                }
                sig.result.substitute(&bound)
            }
            None => opaque(Why::Trait),
        }
    }

    pub fn is_type(&self, name: &str) -> bool {
        self.types.contains_key(leaf(name)) || self.aliases.contains_key(leaf(name))
    }

    /// The std module path a name was imported from (`strings` after `use std::strings`), or `std::..` itself.
    pub fn is_std(&self, name: &str) -> bool {
        let first = name.split("::").next().unwrap_or(name);
        first == "std"
            || self
                .imports
                .get(first)
                .is_some_and(|p| p.first().is_some_and(|m| m == "std"))
    }

    pub fn is_module(&self, name: &str) -> bool {
        self.modules.iter().any(|m| m == name) || self.imports.contains_key(name)
    }

    /// The type parameters a function's body sees, and the type of its `self`.
    pub fn context(
        &self,
        f: &FunctionDecl<'_>,
        outer: &[TypeParam],
    ) -> (Vec<String>, Option<ValueType>) {
        let generics: Vec<String> = names(outer)
            .into_iter()
            .chain(names(&f.type_params))
            .collect();
        let owner = f.parent_type.as_ref().map(|p| self.owner(p, &names(outer)));
        (generics, owner)
    }
}
