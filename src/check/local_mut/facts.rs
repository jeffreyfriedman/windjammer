//! Whole-program facts the mutability check reads: which methods change their receiver and which parameters are
//! lent for change, decided by the IR solver (user code) and by the `&mut self` declarations of
//! `std/rust_core.wji` (core types); declared field, payload and result types. Nothing here matches names.

use crate::analyzer::trait_receivers::TraitReceivers;
use crate::analyzer::SignatureRegistry;
use crate::program_analysis::{Analyzed, FileKey, Globals, ProgramAnalysis};
use crate::ir::safety_type::OwnedType;
use crate::ir::stdlib_tables::StdlibTables;
use crate::parser::ast::core::{EnumVariantData, FunctionDecl, Item, Program};
use crate::parser::Type;
use crate::type_classification::type_name_leaf;
use crate::typing::core_surface::CoreSurface;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// One callable as the solver decided it.
#[derive(Debug, Clone, PartialEq)]
pub struct Callable {
    /// The receiver is `&mut self`.
    pub changes_receiver: bool,
    /// Declared with a `self` receiver.
    pub has_self: bool,
    /// Per value parameter (receiver excluded): lent for change (`&mut`).
    pub lends_param: Vec<bool>,
    /// Per value parameter (receiver excluded): declared `edit` (or the old `&mut T`), so every call marks it
    /// (WJ0218, `edit_marker.rs`). Read from the declaration alone.
    pub marked: Vec<bool>,
    /// The declared result type (`Self` replaced by the impl type).
    pub ret: Option<Type>,
}

#[derive(Default)]
pub struct Facts {
    pub core: Option<&'static CoreSurface>,
    /// `(type, method)` by the type's last path segment. `None`: two declarations disagree (not decided).
    methods: HashMap<(String, String), Option<Callable>>,
    /// Free functions by name (last path segment). `None`: ambiguous.
    fns: HashMap<String, Option<Callable>>,
    /// Per function, `(owner, name)`: the value parameters the solver makes the callee's own.
    /// `None`: two declarations disagree.
    pub(super) kept: HashMap<(Option<String>, String), Option<Vec<bool>>>,
    /// The same for number and bool parameters, by what their bodies do (`param_moved.rs`): `true` when any
    /// declaration of the name gives the parameter away.
    kept_scalars: HashMap<(Option<String>, String), Vec<bool>>,
    /// Every function with a body, as each file declares it (two files may declare one name): `fn_value.rs`.
    pub(super) declared: super::fn_value::Declarations,
    /// Declared value parameters of `owner::name`. `None`: two declarations disagree.
    formals: HashMap<(Option<String>, String), Option<Vec<(String, Type)>>>,
    /// Struct name -> field -> declared type.
    pub fields: HashMap<String, HashMap<String, Type>>,
    /// Enum name -> variant -> tuple payload types.
    pub variants: HashMap<String, HashMap<String, Vec<Type>>>,
    /// Every struct and enum the program declares.
    pub types: HashSet<String>,
    /// Type names declared more than once with different fields.
    conflicting: HashSet<String>,
    /// Files the analyzer could not analyze: nothing is reported in them.
    pub unanalyzed: HashSet<String>,
    /// Trait name -> the types that implement it: a method whose receiver the trait leaves to inference changes it
    /// when an implementation does.
    trait_impls: HashMap<String, Vec<String>>,
    /// Every declaration of the program, analyzed or not, by name (last path segment): the value-parameter
    /// positions any of them marks `edit`. A call the facts above do not decide (an unknown, ambiguous or std callee)
    /// may mark only these; `false` for functions without a receiver, `true` for methods with one.
    marks_by_name: HashMap<(bool, String), Vec<bool>>,
    /// `use a::b::show as show_sink`: the alias -> the names it may stand for (last path segments), so a call
    /// through the alias is judged by the declarations of the original.
    aliases: HashMap<String, Vec<String>>,
}

fn strip_generics(name: &str) -> &str {
    type_name_leaf(name)
}

fn self_to(t: &Type, owner: &str) -> Type {
    match t {
        Type::Custom(n) if n == "Self" => Type::Custom(owner.to_string()),
        Type::Reference(x) => Type::Reference(Box::new(self_to(x, owner))),
        Type::MutableReference(x) => Type::MutableReference(Box::new(self_to(x, owner))),
        Type::Option(x) => Type::Option(Box::new(self_to(x, owner))),
        Type::Result(a, b) => Type::Result(Box::new(self_to(a, owner)), Box::new(self_to(b, owner))),
        Type::Vec(x) => Type::Vec(Box::new(self_to(x, owner))),
        other => other.clone(),
    }
}

fn insert<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Option<Callable>>, key: K, c: Callable) {
    match map.get(&key) {
        None => {
            map.insert(key, Some(c));
        }
        Some(Some(old)) if *old == c => {}
        Some(_) => {
            map.insert(key, None);
        }
    }
}

fn quiet<T>(f: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

/// The most analyzer rounds the facts take (the build's convergence limit is 10).
const MAX_ROUNDS: usize = 10;

type Modes = Vec<(FunctionDecl<'static>, HashMap<String, OwnedType>)>;

/// The solver's modes of one file's functions, and the file's registry, from its analysis.
fn solve_file(analysis: &crate::program_analysis::Analysis, tables: &Arc<StdlibTables>, struct_fields: &HashMap<String, HashMap<String, Type>>) -> Option<(Modes, SignatureRegistry)> {
    let Ok(Analyzed { functions: analyzed, registry, .. }) = &analysis.result else {
        return None;
    };
    let module = crate::ir::IrPipeline::new().with_stdlib_tables(tables.clone()).lower_to_ir(analyzed, registry, Some(struct_fields));
    let lent = |irf: &crate::ir::IrFunction| -> HashMap<String, OwnedType> { irf.param_types.iter().map(|(n, st)| (n.clone(), st.ownership.clone())).collect() };
    let modes = analyzed.iter().zip(module.functions.iter()).map(|(af, irf)| (af.decl.clone(), lent(irf))).collect();
    Some((modes, registry.clone()))
}

/// One file of the program: its name, the text that was parsed and the parse.
pub struct SourceFile<'a> {
    pub name: &'a str,
    pub text: &'a str,
    pub program: &'a Program<'static>,
}

impl Facts {
    /// Facts for every file of one program: two analyzer passes (the second with the signatures of all files, as
    /// the build does; more rounds while a trait method's write still travels), then the IR solver per file. The first pass is the analysis the rest of the check already
    /// has (`session`), the second is computed here once per program.
    pub fn build(
        files: &[SourceFile<'_>],
        tables: Arc<StdlibTables>,
        session: &ProgramAnalysis,
    ) -> Self {
        crate::debug_env::count(crate::debug_env::Stage::FactsBuild);
        let mut facts = Facts {
            core: Some(crate::ir::stdlib_tables::shared_core_surface()),
            ..Default::default()
        };
        for f in files {
            facts.declarations(&f.program.items);
        }
        for n in std::mem::take(&mut facts.conflicting) {
            facts.fields.remove(&n);
            facts.variants.remove(&n);
            facts.types.remove(&n);
        }
        let keys: Vec<FileKey> = files.iter().map(|f| FileKey::new(f.name, f.text)).collect();
        let mut global = SignatureRegistry::new();
        let mut trait_receivers = TraitReceivers::default();
        let mut merged = Vec::new();
        for (f, key) in files.iter().zip(&keys) {
            match quiet(|| session.first_pass(key, f.program)) {
                Some(first) if first.result.is_ok() => {
                    if let Ok(ok) = &first.result {
                        global.merge(&ok.registry);
                        trait_receivers.merge(&ok.trait_receivers);
                    }
                    merged.push(key.clone());
                }
                _ => {
                    facts.unanalyzed.insert(f.name.to_string());
                }
            }
        }
        let trait_receivers = Arc::new(trait_receivers);
        let struct_fields: HashMap<String, HashMap<String, Type>> = facts.fields.clone();
        let round = |n: usize, global: &Arc<SignatureRegistry>, unanalyzed: &HashSet<String>| {
            let globals = if n == 2 { Globals::Merged(merged.clone()) } else { Globals::Round(merged.clone(), n) };
            let solve = |(f, key): (&SourceFile<'_>, &FileKey)| {
                if unanalyzed.contains(f.name) {
                    return None;
                }
                quiet(|| solve_file(&session.second_pass(key, f.program, globals.clone(), global, &trait_receivers), &tables, &struct_fields)).flatten()
            };
            files.iter().zip(&keys).map(solve).collect::<Vec<_>>()
        };
        let mut global = Arc::new(global);
        let mut solved = round(2, &global, &facts.unanalyzed);
        // A parameter written through a trait method another file implements is known to its function's file only
        // from the second pass on; its forwarders in other files learn it from the rounds after (SPEC-OWN-004).
        for n in 3..=MAX_ROUNDS {
            if !trait_receivers.writes_any() {
                break;
            }
            let mut next = (*global).clone();
            solved.iter().flatten().for_each(|(_, registry)| next.merge(registry));
            global = Arc::new(next);
            let again = round(n, &global, &facts.unanalyzed);
            let settled = again.iter().map(|s| s.as_ref().map(|s| &s.0)).eq(solved.iter().map(|s| s.as_ref().map(|s| &s.0)));
            solved = again;
            if settled {
                break;
            }
        }
        for (f, file) in files.iter().zip(solved) {
            match file {
                Some((modes, _)) if !facts.unanalyzed.contains(f.name) => {
                    for (decl, modes) in modes {
                        facts.record(f.name, &decl, &modes);
                    }
                }
                _ => {
                    facts.unanalyzed.insert(f.name.to_string());
                }
            }
        }
        facts.trait_receivers_from_impls();
        facts
    }

    fn declarations(&mut self, items: &[Item<'static>]) {
        for item in items {
            match item {
                Item::Use {
                    path,
                    alias: Some(alias),
                    ..
                } => {
                    if let Some(original) = path.last() {
                        let targets = self.aliases.entry(alias.clone()).or_default();
                        if !targets.contains(original) {
                            targets.push(original.clone());
                        }
                    }
                }
                Item::Struct { decl, .. } => {
                    let name = strip_generics(&decl.name).to_string();
                    self.types.insert(name.clone());
                    let fields = decl.fields.iter().map(|f| (f.name.clone(), f.field_type.clone()));
                    // tuple structs: fields `0`, `1`, ...
                    let tuple = decl.tuple_fields.iter().flatten().enumerate().map(|(i, t)| (i.to_string(), t.clone()));
                    let declared: HashMap<String, Type> = fields.chain(tuple).collect();
                    // two different structs of one name (separate programs checked together): neither decides
                    match self.fields.get(&name) {
                        Some(old) if *old != declared => {
                            self.conflicting.insert(name.clone());
                        }
                        _ => {
                            self.fields.insert(name, declared);
                        }
                    }
                }
                Item::Enum { decl, .. } => {
                    let name = strip_generics(&decl.name).to_string();
                    self.types.insert(name.clone());
                    let declared: HashMap<String, Vec<Type>> = decl
                        .variants
                        .iter()
                        .filter_map(|v| match &v.data {
                            EnumVariantData::Tuple(ts) => Some((v.name.clone(), ts.clone())),
                            _ => None,
                        })
                        .collect();
                    match self.variants.get(&name) {
                        Some(old) if *old != declared => {
                            self.conflicting.insert(name.clone());
                        }
                        _ => {
                            self.variants.insert(name, declared);
                        }
                    }
                }
                Item::Mod { items, .. } => self.declarations(items),
                Item::Trait { decl, .. } => {
                    decl.methods
                        .iter()
                        .for_each(|m| self.marks_of(&m.name, &m.parameters));
                    self.trait_methods(decl)
                }
                Item::Impl { block, .. } => {
                    block
                        .functions
                        .iter()
                        .for_each(|f| self.marks_of(&f.name, &f.parameters));
                    if let Some(t) = &block.trait_name {
                        self.trait_impls.entry(strip_generics(t).to_string()).or_default().push(strip_generics(&block.type_name).to_string());
                    }
                }
                Item::Function { decl, .. } => self.marks_of(&decl.name, &decl.parameters),
                _ => {}
            }
        }
    }

    /// Add one declaration's `edit` positions to [`Facts::marks_by_name`].
    fn marks_of(&mut self, name: &str, parameters: &[crate::parser::ast::core::Parameter<'_>]) {
        let has_self = parameters.iter().any(|p| p.name == "self");
        let marked = marked_params(parameters);
        let known = self
            .marks_by_name
            .entry((has_self, name.to_string()))
            .or_default();
        known.resize(known.len().max(marked.len()), false);
        marked.iter().enumerate().for_each(|(i, m)| known[i] |= m);
    }

    /// The value-parameter positions some declaration named `name` marks `edit` (`has_self`: a method called on a
    /// value). Empty when no declaration of the program has that name, as for a std function or method.
    pub fn marks_by_name(&self, has_self: bool, name: &str) -> Vec<bool> {
        let leaf = type_name_leaf(name);
        let mut known: Vec<bool> = Vec::new();
        let originals = self.aliases.get(leaf).map(Vec::as_slice).unwrap_or(&[]);
        for n in std::iter::once(leaf).chain(originals.iter().map(String::as_str)) {
            let marks = self
                .marks_by_name
                .get(&(has_self, n.to_string()))
                .map_or(&[][..], Vec::as_slice);
            known.resize(known.len().max(marks.len()), false);
            marks.iter().enumerate().for_each(|(i, m)| known[i] |= m);
        }
        known
    }

    /// Some declaration of the program (a function or a method, with or without a receiver) is named `name`.
    pub fn declares_name(&self, name: &str) -> bool {
        let leaf = type_name_leaf(name);
        let originals = self.aliases.get(leaf).map(Vec::as_slice).unwrap_or(&[]);
        std::iter::once(leaf)
            .chain(originals.iter().map(String::as_str))
            .any(|n| {
                self.marks_by_name.contains_key(&(false, n.to_string()))
                    || self.marks_by_name.contains_key(&(true, n.to_string()))
            })
    }

    /// Some declaration of the program is a method named `name` (with a `self` receiver).
    pub fn has_method_named(&self, name: &str) -> bool {
        let leaf = type_name_leaf(name);
        let originals = self.aliases.get(leaf).map(Vec::as_slice).unwrap_or(&[]);
        std::iter::once(leaf)
            .chain(originals.iter().map(String::as_str))
            .any(|n| self.marks_by_name.contains_key(&(true, n.to_string())))
    }

    /// A trait's methods, by their declared receivers: a call through `dyn Trait` (or `Box<dyn Trait>`) of a `&mut self`
    /// method changes the value it is called on.
    fn trait_methods(&mut self, decl: &crate::parser::ast::core::TraitDecl<'static>) {
        let name = strip_generics(&decl.name).to_string();
        self.types.insert(name.clone());
        for m in &decl.methods {
            let lends = |p: &crate::parser::ast::core::Parameter<'_>| {
                matches!(p.ownership, crate::parser::ast::ownership::OwnershipHint::Mut) || matches!(p.type_, Type::MutableReference(_))
            };
            let receiver = m.parameters.iter().find(|p| p.name == "self");
            let c = Callable {
                changes_receiver: receiver.is_some_and(lends),
                has_self: receiver.is_some(),
                lends_param: m.parameters.iter().filter(|p| p.name != "self").map(|p| lends(p) && !is_copy_scalar(&p.type_)).collect(),
                marked: marked_params(&m.parameters),
                ret: m.return_type.as_ref().map(|t| self_to(t, &name)),
            };
            insert(&mut self.methods, (name.clone(), m.name.clone()), c);
            self.record_formals(Some(name.clone()), &m.name, &m.parameters);
        }
    }

    fn record_formals(&mut self, owner: Option<String>, name: &str, parameters: &[crate::parser::ast::core::Parameter<'_>]) {
        let types: Vec<(String, Type)> = parameters.iter().filter(|p| p.name != "self").map(|p| (p.name.clone(), p.type_.clone())).collect();
        self.formals
            .entry((owner, name.to_string()))
            .and_modify(|known| {
                if known.as_ref() != Some(&types) {
                    *known = None;
                }
            })
            .or_insert(Some(types));
    }

    /// A trait method declared with a bare `self` changes its receiver when an implementation's method does (the
    /// receiver the implementations are compiled with).
    fn trait_receivers_from_impls(&mut self) {
        for (trait_name, impls) in &self.trait_impls {
            let methods: Vec<String> = self.methods.keys().filter(|(t, _)| t == trait_name).map(|(_, m)| m.clone()).collect();
            for m in methods {
                let changes = impls.iter().any(|ty| self.method(ty, &m).is_some_and(|c| c.changes_receiver));
                // a parameter an implementation changes is lent by every implementation (SPEC-OWN-004 through a trait)
                let mut lent: Vec<bool> = Vec::new();
                for c in impls.iter().filter_map(|ty| self.method(ty, &m)) {
                    lent.resize(lent.len().max(c.lends_param.len()), false);
                    c.lends_param.iter().enumerate().for_each(|(i, l)| lent[i] |= l);
                }
                if let Some(Some(c)) = self.methods.get_mut(&(trait_name.clone(), m)) {
                    c.changes_receiver |= changes && c.has_self;
                    for (i, lends) in c.lends_param.iter_mut().enumerate() {
                        *lends |= lent.get(i) == Some(&true);
                    }
                }
            }
        }
    }

    fn record(&mut self, file: &str, decl: &FunctionDecl<'static>, modes: &HashMap<String, OwnedType>) {
        let owner = decl.parent_type.as_deref().map(|p| strip_generics(p).to_string());
        let has_self = decl.parameters.iter().any(|p| p.name == "self");
        let lends = |name: &str, declared: &Type| matches!(modes.get(name), Some(OwnedType::MutRef(_))) || matches!(declared, Type::MutableReference(_));
        let lends_param = decl
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| lends(&p.name, &p.type_))
            .collect();
        let changes_receiver = has_self && decl.parameters.iter().find(|p| p.name == "self").is_some_and(|p| lends("self", &p.type_));
        let ret = decl.return_type.as_ref().map(|t| match &owner {
            Some(o) => self_to(t, o),
            None => t.clone(),
        });
        let c = Callable {
            changes_receiver,
            has_self,
            lends_param,
            marked: marked_params(&decl.parameters),
            ret,
        };
        let kept: Vec<bool> = decl
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .map(|p| matches!(modes.get(&p.name), Some(OwnedType::Owned)))
            .collect();
        self.kept
            .entry((owner.clone(), decl.name.clone()))
            .and_modify(|k| {
                if k.as_ref() != Some(&kept) {
                    *k = None;
                }
            })
            .or_insert(Some(kept));
        self.declared.entry((owner.clone(), decl.name.clone())).or_default().push(super::fn_value::Declared::new(file, decl, &c));
        self.record_formals(owner.clone(), &decl.name, &decl.parameters);
        match owner {
            Some(o) => insert(&mut self.methods, (o, decl.name.clone()), c),
            None => insert(&mut self.fns, decl.name.clone(), c),
        }
    }

    /// The method `name` of the user type `ty` (last path segment), when one declaration decides it.
    pub fn method(&self, ty: &str, name: &str) -> Option<&Callable> {
        self.methods.get(&(strip_generics(ty).to_string(), name.to_string()))?.as_ref()
    }

    /// Which value parameters of `owner::name` (or the free function) are the callee's own.
    pub fn kept(&self, owner: Option<&str>, name: &str) -> Option<&Vec<bool>> {
        self.kept.get(&(owner.map(|o| strip_generics(o).to_string()), type_name_leaf(name).to_string()))?.as_ref()
    }

    pub fn kept_scalars(&self, owner: Option<&str>, name: &str) -> Option<&Vec<bool>> {
        self.kept_scalars.get(&(owner.map(|o| strip_generics(o).to_string()), type_name_leaf(name).to_string()))
    }

    /// The value parameter `index` of `owner::name` is not lent.
    pub fn not_lent(&mut self, owner: Option<&str>, name: &str, index: usize) {
        let c = match owner {
            Some(o) => self.methods.get_mut(&(strip_generics(o).to_string(), name.to_string())),
            None => self.fns.get_mut(name),
        };
        if let Some(l) = c.and_then(Option::as_mut).and_then(|c| c.lends_param.get_mut(index)) {
            *l = false;
        }
    }

    /// The value parameters marked in `lent` are not `owner::name`'s own. Whether this changes one.
    pub fn clear_kept(&mut self, owner: Option<&str>, name: &str, lent: &[bool]) -> bool {
        let Some(Some(kept)) = self.kept.get_mut(&(owner.map(|o| strip_generics(o).to_string()), name.to_string())) else { return false };
        let before = kept.clone();
        kept.iter_mut().zip(lent).for_each(|(k, l)| *k &= !l);
        *kept != before
    }

    /// Whether this adds one.
    pub fn add_kept_scalars(&mut self, owner: Option<&str>, name: &str, gives: &[bool]) -> bool {
        let known = self.kept_scalars.entry((owner.map(|o| strip_generics(o).to_string()), name.to_string())).or_default();
        known.resize(known.len().max(gives.len()), false);
        let before = known.clone();
        gives.iter().enumerate().for_each(|(i, g)| known[i] |= g);
        *known != before
    }

    /// The declared value parameters of `owner::name` (or the free function), when its declarations agree.
    pub fn formals(&self, owner: Option<&str>, name: &str) -> Option<&Vec<(String, Type)>> {
        self.formals.get(&(owner.map(|o| strip_generics(o).to_string()), type_name_leaf(name).to_string()))?.as_ref()
    }

    /// The free function `name` (last path segment), when one declaration decides it.
    pub fn function(&self, name: &str) -> Option<&Callable> {
        self.fns.get(type_name_leaf(name))?.as_ref()
    }
}

/// Per value parameter (receiver excluded): declared `edit`, or the old spelling `&mut T`.
pub fn marked_params(parameters: &[crate::parser::ast::core::Parameter<'_>]) -> Vec<bool> {
    parameters
        .iter()
        .filter(|p| p.name != "self")
        .map(|p| {
            crate::parser::edit_marker::is_edit_parameter(p)
                || matches!(p.type_, Type::MutableReference(_))
        })
        .collect()
}

/// A scalar passed by value (`int`, `f32`, `bool`, ...): the callee changes its own copy.
pub fn is_copy_scalar(t: &Type) -> bool {
    !matches!(t, Type::Reference(_)) && crate::type_classification::is_copy_pass_by_value_formal(t)
}
