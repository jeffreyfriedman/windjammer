//! Trait Derivation Module
//!
//! Handles automatic trait derivation for structs and enums.
//! Determines which traits (Debug, Clone, Copy, PartialEq, Eq, Hash, Default)
//! can be safely derived based on field/variant types.

use crate::parser::*;

use super::CodeGenerator;

/// (types supporting `PartialEq`, (structs that cannot derive Debug/Clone, every declared type name, the declarations
/// a `Clone` fact is read from)) of a crate.
pub type CrateDeclFacts = (
    std::collections::HashSet<String>,
    (
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
        CloneDecls,
    ),
);

/// The declarations a type's `Clone` fact is read from, over every module of the crate. A struct's emitted derive set
/// holds `Clone` when the user lists it (`@derive(Clone)`, `@auto(Clone)`) or when no field precludes the auto-derive
/// (`trait_object_types`); an enum's derive set always holds it; a hand-written `impl Clone for T` stands for itself;
/// a `type` alias is its target (ADR-0051 D3).
#[derive(Clone, Debug, Default)]
pub struct CloneDecls {
    /// Structs whose `@derive(..)` / `@auto(..)` lists `Clone`.
    pub(crate) listed_clone: std::collections::HashSet<String>,
    /// Types with a hand-written `impl Clone for T`.
    pub(crate) clone_impls: std::collections::HashSet<String>,
    /// Enums the crate declares.
    pub(crate) enums: std::collections::HashSet<String>,
    /// `type Name = Target` aliases, by name.
    pub(crate) aliases: std::collections::HashMap<String, Type>,
}

impl CloneDecls {
    fn extend(&mut self, other: CloneDecls) {
        self.listed_clone.extend(other.listed_clone);
        self.clone_impls.extend(other.clone_impls);
        self.enums.extend(other.enums);
        self.aliases.extend(other.aliases);
    }

    /// Record the `Clone` declarations of a file's items.
    fn collect(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Struct { decl, .. } => {
                    let mut listed = Vec::new();
                    for d in &decl.decorators {
                        if d.is(DecoratorKind::Derive) || d.is(DecoratorKind::Auto) {
                            d.collect_trait_identifiers(&mut listed);
                        }
                    }
                    if listed.iter().any(|t| t == "Clone") {
                        self.listed_clone.insert(decl.name.clone());
                    }
                }
                Item::Enum { decl, .. } => {
                    self.enums.insert(decl.name.clone());
                }
                Item::Impl { block, .. } => {
                    let is_clone = block.trait_name.as_deref().is_some_and(|tr| {
                        crate::type_classification::type_name_leaf(tr) == "Clone"
                    });
                    if is_clone {
                        let base = block
                            .type_name
                            .split('<')
                            .next()
                            .unwrap_or(&block.type_name);
                        self.clone_impls
                            .insert(crate::type_classification::type_name_leaf(base).to_string());
                    }
                }
                Item::TypeAlias { name, target, .. } => {
                    self.aliases.insert(name.clone(), target.clone());
                }
                Item::Mod { items, .. } => self.collect(items),
                _ => {}
            }
        }
    }
}

/// Is a field of type `ty` Copy, given the crate's Copy and non-Copy type names? The one rule the enum derive
/// (`#[derive(Copy)]` when every variant field is Copy) and the crate-wide enum facts ([`crate_copy_enums`]) share.
fn copy_by_registries(ty: &Type, copy: &std::collections::HashSet<String>, non_copy: &std::collections::HashSet<String>) -> bool {
    match ty {
        Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => true,
        Type::String => false,
        Type::Reference(_) => true,
        Type::MutableReference(_) => false,
        Type::RawPointer { .. } => true,
        Type::Tuple(types) => types.iter().all(|t| copy_by_registries(t, copy, non_copy)),
        Type::Custom(name) => {
            if non_copy.contains(name.as_str()) {
                return false;
            }
            crate::type_classification::is_copy_primitive(name) || copy.contains(name.as_str())
        }
        _ => false,
    }
}

/// The enums of a crate that derive `Copy`: every variant field is Copy by the rule their declaration is generated
/// with. A module that only uses such an enum (`use crate::kind::Kind`) needs this fact to emit `xs[i] == *d` for
/// a borrowed `d: &Kind`, as the declaring module does; the analyzer's Copy set (`copy`) holds unit-only enums only.
/// A name is included when every enum declared under it in the crate qualifies and no struct shares it, so the
/// result does not depend on the order of the files.
pub fn crate_copy_enums(programs: &[Program<'_>], copy: &std::collections::HashSet<String>, non_copy: &std::collections::HashSet<String>) -> std::collections::HashSet<String> {
    fn walk<'p>(items: &'p [Item<'p>], enums: &mut Vec<&'p EnumDecl>, structs: &mut std::collections::HashSet<&'p str>) {
        for item in items {
            match item {
                Item::Enum { decl, .. } => enums.push(decl),
                Item::Struct { decl, .. } => {
                    structs.insert(decl.name.as_str());
                }
                Item::Mod { items, .. } => walk(items, enums, structs),
                _ => {}
            }
        }
    }
    let mut enums = Vec::new();
    let mut structs = std::collections::HashSet::new();
    for program in programs {
        walk(&program.items, &mut enums, &mut structs);
    }
    let mut known = copy.clone();
    let mut found = std::collections::HashSet::new();
    let mut newly: Vec<String> = Vec::new();
    loop {
        let before = found.len();
        for decl in &enums {
            if structs.contains(decl.name.as_str()) || non_copy.contains(&decl.name) || !decl.type_params.is_empty() {
                continue;
            }
            let qualifies = |e: &EnumDecl| {
                e.variants.iter().all(|v| match &v.data {
                    EnumVariantData::Unit => true,
                    EnumVariantData::Tuple(types) => types.iter().all(|t| copy_by_registries(t, &known, non_copy)),
                    EnumVariantData::Struct(fields) => fields.iter().all(|(_, t)| copy_by_registries(t, &known, non_copy)),
                })
            };
            if enums.iter().filter(|e| e.name == decl.name).all(|e| qualifies(e)) && found.insert(decl.name.clone()) {
                newly.push(decl.name.clone());
            }
        }
        // a pass judges every enum against the Copy set as it stood when the pass began
        known.extend(newly.drain(..));
        if found.len() == before {
            return found;
        }
    }
}

impl CodeGenerator<'_> {
    /// Merge user-listed `#[derive]` traits with compiler-inferred ones.
    ///
    /// Partial `@derive(Clone)` (or `@auto(Clone)`) must not disable Windjammer auto-derive:
    /// nested types and enums still need `Debug` (and other safe traits) for `println!("{:?}")`,
    /// `#[derive(Debug)]` on parent enums, etc.
    ///
    /// Standard library derivable traits are emitted in stable order; any other traits
    /// (e.g. `Serialize`, `Parser`) follow in sorted order.
    pub(super) fn merge_standard_derive_traits(
        explicit: Vec<String>,
        inferred: Vec<String>,
    ) -> Vec<String> {
        use std::collections::HashSet;
        const STANDARD_ORDER: &[&str] = &[
            "Debug",
            "Clone",
            "Copy",
            "PartialEq",
            "Eq",
            "PartialOrd",
            "Ord",
            "Hash",
            "Default",
            "Serialize",
            "Deserialize",
        ];
        let mut names: HashSet<String> = explicit.iter().cloned().collect();
        names.extend(inferred);
        let mut out = Vec::new();
        for &t in STANDARD_ORDER {
            if names.remove(t) {
                out.push(t.to_string());
            }
        }
        let mut extra: Vec<String> = names.into_iter().collect();
        extra.sort();
        out.extend(extra);
        out
    }

    pub(super) fn infer_derivable_traits(&self, struct_: &StructDecl) -> Vec<String> {
        // For tuple structs, check tuple_fields instead of named fields
        let all_types: Vec<&Type> = if let Some(ref tuple_fields) = struct_.tuple_fields {
            tuple_fields.iter().collect()
        } else {
            struct_.fields.iter().map(|f| &f.field_type).collect()
        };

        let has_non_auto_debug_clone_field = all_types
            .iter()
            .any(|t| self.type_precludes_auto_debug_clone(t));

        let mut traits = if has_non_auto_debug_clone_field {
            vec![]
        } else {
            vec!["Debug".to_string(), "Clone".to_string()]
        };

        let has_drop = self.types_with_drop.contains(&struct_.name);
        let all_copy = all_types.iter().all(|t| self.is_copy_type_with_registry(t));
        if !has_non_auto_debug_clone_field && all_copy && !has_drop {
            traits.push("Copy".to_string());
        }

        if self.all_fields_are_partial_eq(&struct_.fields) {
            // For tuple structs, check tuple field types directly
            let partial_eq_ok = if struct_.tuple_fields.is_some() {
                all_types.iter().all(|t| self.is_partial_eq_type(t))
            } else {
                true
            };
            if partial_eq_ok {
                traits.push("PartialEq".to_string());

                let eq_ok = if struct_.tuple_fields.is_some() {
                    all_types.iter().all(|t| self.is_eq_type(t))
                } else {
                    self.all_fields_are_eq(&struct_.fields)
                };
                if eq_ok {
                    traits.push("Eq".to_string());

                    let hash_ok = if struct_.tuple_fields.is_some() {
                        all_types.iter().all(|t| self.is_hashable_type(t))
                    } else {
                        self.all_fields_are_hashable(&struct_.fields)
                    };
                    if hash_ok {
                        traits.push("Hash".to_string());
                    }
                }
            }
        }

        let default_ok = if struct_.tuple_fields.is_some() {
            all_types.iter().all(|t| self.has_default(t))
        } else {
            self.all_fields_have_default(&struct_.fields)
        };
        if default_ok {
            traits.push("Default".to_string());
        }

        // Auto-derive Serialize/Deserialize when serde is available (project uses std::json
        // or is compiled as part of a multi-file project with windjammer-runtime).
        if !has_non_auto_debug_clone_field
            && (self.serde_available || self.needs_serde_imports)
            && all_types.iter().all(|t| self.type_is_serde_derivable(t, 0))
        {
            traits.push("Serialize".to_string());
            traits.push("Deserialize".to_string());
        }

        self.drop_hand_implemented_traits(&struct_.name, &mut traits);
        traits
    }

    /// False when `ty` (transitively through this crate's structs) names a type imported from another crate:
    /// that type may not implement `Serialize`, so a derive over it would break the build.
    fn type_is_serde_derivable(&self, ty: &Type, depth: usize) -> bool {
        if depth > 8 {
            return true;
        }
        match ty {
            Type::Vec(inner)
            | Type::Option(inner)
            | Type::Reference(inner)
            | Type::MutableReference(inner) => self.type_is_serde_derivable(inner, depth),
            Type::Tuple(items) => items.iter().all(|t| self.type_is_serde_derivable(t, depth)),
            Type::Array(inner, _) => self.type_is_serde_derivable(inner, depth),
            Type::Parameterized(base, args) => {
                self.named_type_is_serde_derivable(base, depth)
                    && args.iter().all(|a| self.type_is_serde_derivable(a, depth))
            }
            Type::Custom(name) => self.named_type_is_serde_derivable(name, depth),
            Type::FunctionPointer { .. } | Type::ClosureTrait { .. } | Type::TraitObject(_) | Type::ImplTrait(_) => false,
            _ => true,
        }
    }

    /// ADR-0027: an enum derives `Serialize`/`Deserialize` under the same rule as a struct.
    pub(super) fn enum_is_serde_derivable(&self, e: &EnumDecl) -> bool {
        use crate::parser::EnumVariantData;
        (self.serde_available || self.needs_serde_imports)
            && e.variants.iter().all(|v| match &v.data {
                EnumVariantData::Unit => true,
                EnumVariantData::Tuple(ts) => ts.iter().all(|t| self.type_is_serde_derivable(t, 0)),
                EnumVariantData::Struct(fs) => fs.iter().all(|(_, t)| self.type_is_serde_derivable(t, 0)),
            })
    }

    fn named_type_is_serde_derivable(&self, name: &str, depth: usize) -> bool {
        let leaf = crate::type_classification::type_name_leaf(name);
        // A dependency's type implements `Serialize` exactly when its crate derives it: its fields say nothing.
        if !self.user_declared_struct_names.contains(leaf) {
            let declared = self.signature_registry.dependency_type_serde(leaf).or_else(|| {
                self.global_signature_registry.as_ref().and_then(|g| g.dependency_type_serde(leaf))
            });
            if let Some(derives) = declared {
                return derives;
            }
        }
        if let Some(fields) = self.lookup_struct_field_types(leaf) {
            return fields.values().all(|t| self.type_is_serde_derivable(t, depth + 1));
        }
        let prefix = format!("{leaf}::");
        let variants: Vec<&Vec<Type>> = self.enum_variant_types.iter().filter(|(k, _)| k.starts_with(&prefix)).map(|(_, v)| v).collect();
        if !variants.is_empty() {
            return variants.iter().all(|ts| ts.iter().all(|t| self.type_is_serde_derivable(t, depth + 1)));
        }
        !self.idiom.foreign_imported_types.contains(leaf)
    }

    /// A hand-written `impl Trait for T` replaces the auto-derive of `Trait` (a derive plus an impl is E0119).
    /// A hand-written `Clone` also rules out the derived `Copy`.
    pub(super) fn drop_hand_implemented_traits(&self, type_name: &str, traits: &mut Vec<String>) {
        let has = |t: &str| {
            self.idiom.user_trait_impls
                .contains(&(type_name.to_string(), t.to_string()))
        };
        let clone_by_hand = has("Clone");
        traits.retain(|t| !has(t) && !(clone_by_hand && t == "Copy"));
    }

    /// Types that prevent auto-deriving `Debug`/`Clone` on a struct (trait objects, `mpsc::Receiver`, …).
    ///
    /// User-defined struct names use `trait_object_types` (filled by `collect_trait_object_types`)
    /// so an outer struct is treated as containing a trait object when a field's type is a struct
    /// that (transitively) holds `dyn` / `trait X` or other non-derivable std types.
    pub(super) fn type_precludes_auto_debug_clone(&self, type_: &Type) -> bool {
        match type_ {
            // a closure trait object, and a `fn(A) -> R` field (emitted `Box<dyn Fn(A) -> R>`, stored_callables)
            Type::TraitObject(_) | Type::ImplTrait(_) | Type::ClosureTrait { .. } | Type::FunctionPointer { .. } => true,
            Type::Vec(inner)
            | Type::Option(inner)
            | Type::Reference(inner)
            | Type::MutableReference(inner) => self.type_precludes_auto_debug_clone(inner),
            Type::Parameterized(base, args) => {
                if crate::type_classification::is_shared_ownership_wrapper(base) {
                    // `Arc<Mutex<T>>` / `Arc<AtomicI64>` / `Arc<T>` are Clone; only the
                    // *payload* can block Debug (e.g. nested Receiver). Skip Mutex/RwLock
                    // and atomic leaves — they are !Clone bare but fine under Arc (P3.594).
                    args.iter().any(|a| match a {
                        Type::Parameterized(inner_base, inner_args)
                            if crate::type_classification::is_std_non_auto_debug_clone_type(
                                inner_base,
                            ) && matches!(
                                crate::type_classification::type_name_leaf(inner_base),
                                "Mutex" | "RwLock"
                            ) =>
                        {
                            inner_args
                                .iter()
                                .any(|t| self.type_precludes_auto_debug_clone(t))
                        }
                        Type::Custom(name)
                            if crate::type_classification::is_atomic_sync_type(name) =>
                        {
                            false
                        }
                        Type::Parameterized(inner_base, _)
                            if crate::type_classification::is_atomic_sync_type(inner_base) =>
                        {
                            false
                        }
                        _ => self.type_precludes_auto_debug_clone(a),
                    })
                } else {
                    crate::type_classification::is_std_non_auto_debug_clone_type(base)
                        || args.iter().any(|a| self.type_precludes_auto_debug_clone(a))
                }
            }
            Type::Result(ok, err) => {
                self.type_precludes_auto_debug_clone(ok)
                    || self.type_precludes_auto_debug_clone(err)
            }
            Type::Array(inner, _) => self.type_precludes_auto_debug_clone(inner),
            Type::Tuple(types) => types
                .iter()
                .any(|t| self.type_precludes_auto_debug_clone(t)),
            Type::Custom(name)
                if name == "String" || crate::type_classification::is_copy_primitive(name) =>
            {
                false
            }
            Type::Custom(name) => {
                crate::type_classification::is_std_non_auto_debug_clone_type(name)
                    || self.trait_object_types.contains(name)
                    // a scanned runtime struct without `Clone` (a socket, a connection): deriving over it cannot compile
                    || self.type_is_runtime_non_clone(type_)
            }
            _ => false,
        }
    }

    /// Backward-compatible alias for call sites that only care about trait objects.
    pub(super) fn type_contains_trait_object(&self, type_: &Type) -> bool {
        self.type_precludes_auto_debug_clone(type_)
    }

    /// Fixpoint pass: record every struct that transitively contains a type that blocks Debug/Clone derive.
    pub(super) fn collect_trait_object_types(&mut self, program: &Program) {
        self.collect_trait_object_types_all(&[program]);
    }

    /// The same fixpoint over every file of a crate. A struct holding a type declared in another module is decided
    /// by that declaration, never by the file at hand, so the result does not depend on file order. The names of
    /// every type the crate declares are recorded first: a user `Connection` is not the runtime's `Connection`.
    pub fn collect_trait_object_types_all(&mut self, programs: &[&Program]) {
        for program in programs {
            self.idiom.clone_decls.collect(&program.items);
            for item in &program.items {
                match item {
                    Item::Struct { decl, .. } => {
                        self.idiom.crate_user_type_names.insert(decl.name.clone());
                    }
                    Item::Enum { decl, .. } => {
                        self.idiom.crate_user_type_names.insert(decl.name.clone());
                    }
                    _ => {}
                }
            }
        }
        loop {
            let sz = self.trait_object_types.len();

            for program in programs {
                for item in &program.items {
                    if let Item::Struct { decl: s, .. } = item {
                        if self.trait_object_types.contains(&s.name) {
                            continue;
                        }
                        let field_types: Vec<&Type> = if let Some(ref tf) = s.tuple_fields {
                            tf.iter().collect()
                        } else {
                            s.fields.iter().map(|f| &f.field_type).collect()
                        };
                        if field_types
                            .iter()
                            .any(|t| self.type_precludes_auto_debug_clone(t))
                        {
                            self.trait_object_types.insert(s.name.clone());
                        }
                    }
                }
            }

            if self.trait_object_types.len() == sz {
                break;
            }
        }
    }

    /// A struct or enum some module of this crate (or this file) declares: it is that type, not a runtime one of the same name.
    pub(super) fn type_is_declared_in_crate(&self, base: &str) -> bool {
        self.idiom.crate_user_type_names.contains(base) || self.user_declared_struct_names.contains(base)
    }

    /// (structs of the crate that cannot derive Debug/Clone, every type name the crate declares, the `Clone`
    /// declarations).
    pub fn crate_derive_facts_snapshot(
        &self,
    ) -> (
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
        CloneDecls,
    ) {
        (
            self.trait_object_types.clone(),
            self.idiom.crate_user_type_names.clone(),
            self.idiom.clone_decls.clone(),
        )
    }

    /// Seed the declaration facts of the other modules of this crate before generating a file: the types that support
    /// `PartialEq`, and the derive facts (`crate_derive_facts_snapshot`).
    pub fn set_crate_decl_facts(&mut self, facts: CrateDeclFacts) {
        self.partial_eq_types.extend(facts.0);
        self.trait_object_types.extend((facts.1).0);
        self.idiom.crate_user_type_names.extend((facts.1).1);
        self.idiom.clone_decls.extend((facts.1).2);
    }

    /// TDD FIX: Check if a type is Copy, including user-defined types with @derive(Copy)
    pub(super) fn is_copy_type_with_registry(&self, ty: &Type) -> bool {
        copy_by_registries(ty, &self.copy_types_registry, &self.non_copy_types_registry)
    }

    fn all_fields_are_partial_eq(&self, fields: &[crate::parser::StructField]) -> bool {
        fields
            .iter()
            .all(|field| self.is_partial_eq_type(&field.field_type))
    }

    /// Check if all enum variants have only Copy fields.
    pub(super) fn all_enum_variants_are_copy(
        &self,
        variants: &[crate::parser::EnumVariant],
    ) -> bool {
        use crate::parser::EnumVariantData;
        variants.iter().all(|variant| match &variant.data {
            EnumVariantData::Unit => true,
            EnumVariantData::Tuple(types) => {
                types.iter().all(|t| self.is_copy_type_with_registry(t))
            }
            EnumVariantData::Struct(fields) => fields
                .iter()
                .all(|(_, field_type)| self.is_copy_type_with_registry(field_type)),
        })
    }

    pub(super) fn all_enum_variants_are_partial_eq(
        &self,
        variants: &[crate::parser::EnumVariant],
    ) -> bool {
        use crate::parser::EnumVariantData;
        variants.iter().all(|variant| match &variant.data {
            EnumVariantData::Unit => true,
            EnumVariantData::Tuple(types) => types.iter().all(|ty| self.is_partial_eq_type(ty)),
            EnumVariantData::Struct(fields) => fields
                .iter()
                .all(|(_, field_type)| self.is_partial_eq_type(field_type)),
        })
    }

    /// Pre-pass: Collect which custom types (structs/enums) support PartialEq
    ///
    /// Codegen auto-derives `PartialEq` for structs without `@derive` / `@auto` when all fields
    /// support it, and for `@auto` with inferred traits — but nested custom types were only
    /// registered when the inner struct had `@auto`, and recursive checks ignored the registry.
    /// That broke parent structs and enums comparing fields of child structs. Fix: fixpoint
    /// registration mirroring `struct_emits_partial_eq` + `is_partial_eq_type`, and interleave
    /// structs with enums so mutually dependent types converge.
    pub(super) fn collect_partial_eq_types(&mut self, program: &Program) {
        self.collect_partial_eq_types_all(&[program]);
    }

    /// The same fixpoint over every file of a crate: a struct whose field is a struct (or enum) declared in another
    /// module is `PartialEq` when that declaration is (the facts come from the declarations, not the file at hand).
    pub fn collect_partial_eq_types_all(&mut self, programs: &[&Program]) {
        // hand-written impls must be known before derives are inferred
        if let [only] = programs {
            self.collect_user_trait_impls(only);
        } else {
            for program in programs {
                for item in &program.items {
                    if let Item::Impl { block, .. } = item {
                        if let Some(tr) = &block.trait_name {
                            let short = tr.rsplit("::").next().unwrap_or(tr).to_string();
                            self.idiom.user_trait_impls.insert((block.type_name.clone(), short));
                        }
                    }
                }
            }
        }
        for program in programs {
            for item in &program.items {
                if let Item::Enum { decl: e, .. } = item {
                    self.collect_enum_variant_types(e);
                }
            }
        }

        loop {
            let sz = self.partial_eq_types.len();

            for program in programs {
                for item in &program.items {
                    if let Item::Struct { decl: s, .. } = item {
                        if self.partial_eq_types.contains(&s.name) {
                            continue;
                        }
                        if !self.struct_emits_partial_eq(s) {
                            continue;
                        }
                        if s.fields
                            .iter()
                            .all(|f| self.is_partial_eq_type(&f.field_type))
                        {
                            self.partial_eq_types.insert(s.name.clone());
                        }
                    }
                }

                for item in &program.items {
                    if let Item::Enum { decl: e, .. } = item {
                        if self.partial_eq_types.contains(&e.name) {
                            continue;
                        }
                        if self.all_enum_variants_are_partial_eq(&e.variants) {
                            self.partial_eq_types.insert(e.name.clone());
                        }
                    }
                }

                // `type ChannelId = i32`: an alias is `PartialEq` when its target is.
                for item in &program.items {
                    if let Item::TypeAlias {
                        name,
                        type_params,
                        target,
                        ..
                    } = item
                    {
                        if type_params.is_empty()
                            && !self.partial_eq_types.contains(name)
                            && self.is_partial_eq_type(target)
                        {
                            self.partial_eq_types.insert(name.clone());
                        }
                    }
                }
            }

            if self.partial_eq_types.len() == sz {
                break;
            }
        }

        // The facts are keyed by bare name. Two modules may each declare a struct of one name; when any of them
        // does not support `PartialEq`, a parent holding "that name" must not assume it does.
        for program in programs {
            for item in &program.items {
                if let Item::Struct { decl: s, .. } = item {
                    if self.partial_eq_types.contains(&s.name)
                        && !(self.struct_emits_partial_eq(s)
                            && s.fields.iter().all(|f| self.is_partial_eq_type(&f.field_type)))
                    {
                        self.partial_eq_types.remove(&s.name);
                    }
                }
            }
        }
    }

    /// The types of the whole crate that support `PartialEq` (see `collect_partial_eq_types_all`).
    pub fn partial_eq_types_snapshot(&self) -> std::collections::HashSet<String> {
        self.partial_eq_types.clone()
    }


    /// True if `generate_struct` will emit a `#[derive(...)]` that includes `PartialEq`
    /// (explicit `@derive` / `@auto`, or implicit auto-derive when there is no derive decorator).
    fn struct_emits_partial_eq(&self, s: &StructDecl) -> bool {
        if self
            .idiom.user_trait_impls
            .contains(&(s.name.clone(), "PartialEq".to_string()))
        {
            return true;
        }
        let has_auto_or_derive = s
            .decorators
            .iter()
            .any(|d| d.is(DecoratorKind::Auto) || d.is(DecoratorKind::Derive));

        let mut saw_partial_eq = false;
        for d in &s.decorators {
            if d.is(DecoratorKind::Derive) {
                if Self::decorator_identifier_traits(d)
                    .iter()
                    .any(|t| t == "PartialEq")
                {
                    saw_partial_eq = true;
                }
            } else if d.is(DecoratorKind::Auto) {
                let traits = if d.arguments.is_empty() {
                    self.infer_derivable_traits(s)
                } else {
                    Self::decorator_identifier_traits(d)
                };
                if traits.iter().any(|t| t == "PartialEq") {
                    saw_partial_eq = true;
                }
            }
        }

        if saw_partial_eq {
            return true;
        }

        if !has_auto_or_derive {
            return self
                .infer_derivable_traits(s)
                .iter()
                .any(|t| t == "PartialEq");
        }

        false
    }

    fn decorator_identifier_traits(d: &crate::parser::Decorator<'_>) -> Vec<String> {
        d.arguments
            .iter()
            .filter_map(|(_key, expr)| {
                if let Expression::Identifier { name, .. } = expr {
                    Some(name.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    /// Collect field types for each enum variant into the enum_variant_types registry.
    pub(super) fn collect_enum_variant_types(&mut self, e: &crate::parser::EnumDecl) {
        use crate::parser::EnumVariantData;
        for variant in &e.variants {
            let key = format!("{}::{}", e.name, variant.name);
            match &variant.data {
                EnumVariantData::Unit => {
                    self.enum_variant_types.insert(key, vec![]);
                }
                EnumVariantData::Tuple(types) => {
                    self.enum_variant_types.insert(key, types.clone());
                }
                EnumVariantData::Struct(fields) => {
                    let types: Vec<Type> = fields.iter().map(|(_, ty)| ty.clone()).collect();
                    self.enum_variant_types.insert(key.clone(), types);
                    self.enum_variant_struct_fields.insert(key, fields.clone());
                }
            }
        }
    }

    fn all_fields_are_eq(&self, fields: &[crate::parser::StructField]) -> bool {
        fields
            .iter()
            .all(|field| self.is_eq_type(&field.field_type))
    }

    fn all_fields_are_hashable(&self, fields: &[crate::parser::StructField]) -> bool {
        fields
            .iter()
            .all(|field| self.is_hashable_type(&field.field_type))
    }

    fn all_fields_have_default(&self, fields: &[crate::parser::StructField]) -> bool {
        fields
            .iter()
            .all(|field| self.has_default(&field.field_type))
    }

    #[allow(clippy::only_used_in_recursion)]
    fn is_partial_eq_type(&self, ty: &Type) -> bool {
        match ty {
            Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool | Type::String => true,
            Type::Custom(name)
                if matches!(
                    name.as_str(),
                    "String"
                        | "f32"
                        | "f64"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "isize"
                        | "char"
                ) =>
            {
                true
            }
            Type::Custom(name) => self.partial_eq_types.contains(name),
            Type::Reference(inner) | Type::MutableReference(inner) => {
                self.is_partial_eq_type(inner)
            }
            Type::Tuple(types) => types.iter().all(|t| self.is_partial_eq_type(t)),
            Type::Vec(inner) => self.is_partial_eq_type(inner),
            Type::Option(inner) => self.is_partial_eq_type(inner),
            Type::Result(ok, err) => self.is_partial_eq_type(ok) && self.is_partial_eq_type(err),
            Type::Array(inner, _) => self.is_partial_eq_type(inner),
            Type::Parameterized(base, args) => {
                matches!(
                    base.as_str(),
                    "Vec"
                        | "Option"
                        | "Result"
                        | "Box"
                        | "Rc"
                        | "Arc"
                        | "HashMap"
                        | "BTreeMap"
                        | "Cow"
                ) && args.iter().all(|a| self.is_partial_eq_type(a))
            }
            _ => false,
        }
    }

    #[allow(clippy::only_used_in_recursion)]
    fn is_eq_type(&self, ty: &Type) -> bool {
        match ty {
            Type::Int | Type::Int32 | Type::Uint | Type::Bool | Type::String => true,
            Type::Float => false,
            Type::Custom(name) if crate::type_classification::is_float_type(name) => false,
            Type::Custom(name)
                if crate::type_classification::is_integer_type(name)
                    || matches!(name.as_str(), "String" | "char") =>
            {
                true
            }
            Type::Reference(inner) | Type::MutableReference(inner) => self.is_eq_type(inner),
            Type::Tuple(types) => types.iter().all(|t| self.is_eq_type(t)),
            Type::Vec(inner) => self.is_eq_type(inner),
            Type::Option(inner) => self.is_eq_type(inner),
            Type::Result(ok, err) => self.is_eq_type(ok) && self.is_eq_type(err),
            _ => false,
        }
    }

    #[allow(clippy::only_used_in_recursion)]
    pub(super) fn is_hashable_type(&self, ty: &Type) -> bool {
        match ty {
            Type::Int | Type::Int32 | Type::Uint | Type::Bool | Type::String => true,
            Type::Float => false,
            Type::Custom(name) if crate::type_classification::is_float_type(name) => false,
            Type::Custom(name)
                if crate::type_classification::is_integer_type(name)
                    || matches!(name.as_str(), "String" | "char") =>
            {
                true
            }
            Type::Reference(inner) => self.is_hashable_type(inner),
            Type::MutableReference(_) => false,
            Type::Tuple(types) => types.iter().all(|t| self.is_hashable_type(t)),
            Type::Vec(_) => false,
            Type::Option(inner) => self.is_hashable_type(inner),
            _ => false,
        }
    }

    #[allow(clippy::only_used_in_recursion)]
    pub(super) fn has_default(&self, ty: &Type) -> bool {
        match ty {
            Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => true,
            Type::String => true,
            Type::Vec(_) => true,
            Type::Option(_) => true,
            Type::Tuple(types) => types.iter().all(|t| self.has_default(t)),
            Type::Custom(name)
                if matches!(
                    name.as_str(),
                    "String"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "isize"
                        | "f32"
                        | "f64"
                        | "bool"
                        | "char"
                ) =>
            {
                true
            }
            _ => false,
        }
    }
}
