//! What a program's type names stand for beyond the file being analyzed: the type parameters of its generic structs and
//! enums, and its `type` aliases.

use super::{Analyzer, GenericTypes, TypeAliases};
use crate::parser::{Item, Program, Type, TypeParam};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// The type names the files of a library declare. A name that two files declare differently is left out: the file that
/// declares it knows its own.
#[derive(Debug, Clone, Default)]
pub struct LibraryTypes {
    generics: GenericTypes,
    aliases: TypeAliases,
    /// `Analyzer::library_const_types`: the declared type of every module constant.
    pub(crate) consts: Arc<HashMap<String, Type>>,
}

impl LibraryTypes {
    pub fn from_programs(programs: &[Program<'_>]) -> Self {
        let (mut generics, mut aliases) = (Agreed::default(), Agreed::default());
        for item in programs.iter().flat_map(|p| &p.items) {
            match item {
                Item::Struct { decl, .. } => generics.declare(&decl.name, param_names(&decl.type_params)),
                Item::Enum { decl, .. } => generics.declare(&decl.name, param_names(&decl.type_params)),
                Item::TypeAlias { name, type_params, target, .. } => aliases.declare(name, (param_names(type_params), target.clone())),
                _ => {}
            }
        }
        let generics = generics.into_map();
        // A name that is a type of its own in one file and an alias in another is neither here.
        let aliases = aliases.into_map().into_iter().filter(|(name, _)| !generics.contains_key(name)).collect();
        let generics = generics.into_iter().filter(|(_, params)| !params.is_empty()).collect();
        Self { generics: Arc::new(generics), aliases: Arc::new(aliases), consts: Arc::new(Analyzer::library_const_types(programs)) }
    }
}

/// Declarations by name, kept while every file that declares a name declares it alike.
struct Agreed<T>(BTreeMap<String, Option<T>>);

impl<T> Default for Agreed<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T: PartialEq> Agreed<T> {
    fn declare(&mut self, name: &str, declared: T) {
        match self.0.get_mut(name) {
            Some(known) if known.as_ref() == Some(&declared) => {}
            Some(known) => *known = None,
            None => {
                self.0.insert(name.to_string(), Some(declared));
            }
        }
    }

    fn into_map(self) -> BTreeMap<String, T> {
        self.0.into_iter().filter_map(|(name, declared)| Some((name, declared?))).collect()
    }
}

fn param_names(params: &[TypeParam]) -> Vec<String> {
    params.iter().map(|p| p.name.clone()).collect()
}

impl Analyzer<'_> {
    /// The type names and constants of the library's other files. The analyzed file's own are recorded over them.
    pub fn seed_library_types(&mut self, types: &LibraryTypes) {
        self.generic_types = types.generics.clone();
        self.type_aliases = types.aliases.clone();
        self.seed_module_const_types(types.consts.clone());
    }

    /// Records a struct or enum the analyzed file declares: its name is no alias here, whatever another file calls so.
    pub(super) fn record_declared_type(&mut self, name: &str, type_params: &[TypeParam]) {
        if self.type_aliases.contains_key(name) {
            Arc::make_mut(&mut self.type_aliases).remove(name);
        }
        let params = param_names(type_params);
        if params.is_empty() && !self.generic_types.contains_key(name) || self.generic_types.get(name) == Some(&params) {
            return;
        }
        let known = Arc::make_mut(&mut self.generic_types);
        if params.is_empty() {
            known.remove(name);
        } else {
            known.insert(name.to_string(), params);
        }
    }
}
