//! What a trait method does to its receiver, seen from a value whose type is known only by its bounds
//! (`impl T`, `D: T`, `where D: T`, `dyn T`, `Box<dyn T>`). The trait's declaration answers: a declared `&mut self`,
//! a default body that writes, or any implementation that writes (the receiver is the join over all of them).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::{Analyzer, FunctionSignature, OwnershipMode, SignatureRegistry};
use crate::parser::ast::ImplBlock;
use crate::parser::{FunctionDecl, Item, Program, Type, TypeParam};
use crate::type_classification::type_name_leaf;

/// The joins found so far. Monotone: an entry is added, never taken back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraitReceivers {
    /// `(trait, method)` some implementation writes through, where the trait leaves the receiver to be inferred.
    written: BTreeSet<(String, String)>,
    supertraits: BTreeMap<String, Vec<String>>,
}

impl TraitReceivers {
    pub fn is_written(&self, trait_name: &str, method: &str) -> bool {
        self.written.contains(&(type_name_leaf(trait_name).to_string(), method.to_string()))
    }

    /// Some implementation writes the receiver of a trait method that leaves it to be inferred.
    pub fn writes_any(&self) -> bool {
        !self.written.is_empty()
    }

    pub fn merge(&mut self, other: &TraitReceivers) {
        self.written.extend(other.written.iter().cloned());
        for (name, parents) in &other.supertraits {
            self.supertraits.entry(name.clone()).or_insert_with(|| parents.clone());
        }
    }

    /// The traits `program` declares, with their supertraits.
    pub fn declare(&mut self, program: &Program<'_>) {
        for_each_item(&program.items, &mut |item| {
            let Item::Trait { decl, .. } = item else { return };
            if !decl.supertraits.is_empty() && !self.supertraits.contains_key(&decl.name) {
                let names = decl.supertraits.iter().map(|s| type_name_leaf(s).to_string()).collect();
                self.supertraits.insert(decl.name.clone(), names);
            }
        });
    }

    fn with_supertraits(&self, traits: Vec<String>) -> Vec<String> {
        let mut all = traits;
        let mut next = 0;
        while next < all.len() {
            for parent in self.supertraits.get(&all[next]).into_iter().flatten() {
                if !all.contains(parent) {
                    all.push(parent.clone());
                }
            }
            next += 1;
        }
        all
    }
}

/// Bounds of the type parameters in scope of the function being analyzed.
pub(super) type TypeBounds = HashMap<String, Vec<String>>;

/// The items of a program, inline modules included.
fn for_each_item<'p, 'ast>(items: &'p [Item<'ast>], f: &mut impl FnMut(&'p Item<'ast>)) {
    for item in items {
        f(item);
        if let Item::Mod { items, .. } = item {
            for_each_item(items, f);
        }
    }
}

/// The trait a bound names, by its declaration: a bare name the file imports under an alias
/// (`use crate::net::Port as NetPort`, then `P: NetPort`) names the imported trait (`Port`), not the alias.
fn declared_trait_name(written: &str, imports: &HashMap<String, String>) -> String {
    let leaf = type_name_leaf(written.trim());
    let imported = (!written.contains("::")).then(|| imports.get(leaf)).flatten();
    type_name_leaf(imported.map_or(leaf, String::as_str)).to_string()
}

fn collect_bounds(
    bounds: &mut TypeBounds,
    params: &[TypeParam],
    where_clause: &[(String, Vec<String>)],
    imports: &HashMap<String, String>,
) {
    let declared = params.iter().map(|p| (&p.name, &p.bounds)).chain(where_clause.iter().map(|(n, b)| (n, b)));
    for (name, traits) in declared {
        bounds.entry(name.clone()).or_default().extend(traits.iter().map(|t| declared_trait_name(t, imports)));
    }
}

impl<'ast> Analyzer<'ast> {
    pub(super) fn enter_type_bounds(&mut self, func: &FunctionDecl<'ast>) {
        let mut bounds = self.impl_type_bounds.clone();
        collect_bounds(&mut bounds, &func.type_params, &func.where_clause, &self.imported_paths);
        self.type_bounds = bounds;
    }

    /// The facts every method body of `block` is analyzed with (its type, its sibling methods, its bounds).
    pub(super) fn enter_impl_body(&mut self, block: &ImplBlock<'ast>, program: &Program<'ast>) {
        // Same-type impl merge: trait impl methods can call inherent helpers on the same type.
        self.current_impl_functions = Some(Self::merged_impl_methods_for_type(program, &block.type_name));
        let base = block.type_name.split('<').next().unwrap_or(block.type_name.as_str()).to_string();
        self.self_impl_context = Some(super::ImplSelfFieldContext::new(base, program));
        self.impl_type_bounds.clear();
        collect_bounds(&mut self.impl_type_bounds, &block.type_params, &block.where_clause, &self.imported_paths);
    }

    pub(super) fn leave_impl_body(&mut self) {
        self.self_impl_context = None;
        self.current_impl_functions = None;
        self.impl_type_bounds.clear();
    }

    /// The traits a value of type `ty` is known by, supertraits included. Empty for a concrete type.
    fn bound_traits(&self, ty: &Type) -> Vec<String> {
        let named = |list: &str| -> Vec<String> { list.split('+').map(|t| declared_trait_name(t, &self.imported_paths)).collect() };
        let direct = match ty {
            Type::Reference(inner) | Type::MutableReference(inner) => return self.bound_traits(inner),
            // a pointer to a trait object (`Box<dyn T>`): the object's traits
            Type::Parameterized(_, args) if matches!(args.as_slice(), [Type::TraitObject(_)]) => return self.bound_traits(&args[0]),
            Type::ImplTrait(list) | Type::TraitObject(list) => named(list),
            Type::Generic(name) | Type::Custom(name) => self.type_bounds.get(name).cloned().unwrap_or_default(),
            _ => return Vec::new(),
        };
        self.trait_receivers.with_supertraits(direct)
    }

    /// `AnalyzedFunction::param_traits`.
    pub(super) fn param_traits(&self, func: &FunctionDecl<'ast>) -> BTreeMap<String, Vec<String>> {
        let known = func.parameters.iter().map(|p| (p.name.clone(), self.bound_traits(&p.type_)));
        known.filter(|(_, traits)| !traits.is_empty()).collect()
    }

    /// The declaration of `method` in a trait that bounds `ty`.
    pub(super) fn bound_method_signature<'r>(&self, ty: &Type, method: &str, registry: &'r SignatureRegistry) -> Option<&'r FunctionSignature> {
        let declared = |name: &String| registry.signature_declared_at(&format!("{name}::{method}"));
        self.bound_traits(ty).iter().filter_map(declared).find(|sig| sig.has_self_receiver)
    }

    /// Whether `method`, called on a value of type `ty`, changes it, by the declaration of the trait that bounds `ty`.
    /// `None`: `ty` is concrete, or no bounding trait of this program declares `method`.
    pub(super) fn bound_method_writes(&self, ty: &Type, method: &str, registry: &SignatureRegistry) -> Option<bool> {
        let mut declared = None;
        for name in self.bound_traits(ty) {
            if self.trait_receivers.is_written(&name, method) {
                return Some(true);
            }
            let Some(sig) = registry.signature_declared_at(&format!("{name}::{method}")) else { continue };
            if sig.has_self_receiver {
                let writes = sig.param_ownership.first() == Some(&OwnershipMode::MutBorrowed);
                declared = Some(writes || declared == Some(true));
            }
        }
        declared
    }

    /// `raise_trait_receivers_written_by_impls` over every file of a library.
    pub fn raise_trait_receivers_written_by_files(&mut self, programs: &[Program<'ast>], registry: &SignatureRegistry) -> bool {
        programs.iter().fold(false, |raised, program| raised | self.raise_trait_receivers_written_by_impls(program, registry))
    }

    /// Adds every `(trait, method)` an implementation of `program` writes through. Returns whether one was new.
    pub fn raise_trait_receivers_written_by_impls(&mut self, program: &Program<'ast>, registry: &SignatureRegistry) -> bool {
        let mut found = TraitReceivers::clone(&self.trait_receivers);
        found.declare(program);
        let mut blocks = Vec::new();
        for_each_item(&program.items, &mut |item| {
            if let Item::Impl { block, .. } = item {
                blocks.push(block);
            }
        });
        for block in blocks {
            let Some(trait_name) = block.trait_name.as_deref() else { continue };
            if crate::type_classification::is_consuming_operator_trait(type_name_leaf(trait_name)) {
                continue;
            }
            self.enter_impl_body(block, program);
            for func in &block.functions {
                // a builder (`fn with(self) -> Self { self.n = 1; self }`) takes its receiver
                let declares_self = matches!(&func.return_type, Some(Type::Custom(name)) if name == "Self" || func.parent_type.as_ref() == Some(name));
                if !declares_self && self.trait_impl_body_mutates_self_fields(func, registry) {
                    found.written.insert((type_name_leaf(trait_name).to_string(), func.name.clone()));
                }
            }
            self.leave_impl_body();
        }
        let changed = found != *self.trait_receivers;
        if changed {
            self.trait_receivers = Arc::new(found);
        }
        changed
    }
}
