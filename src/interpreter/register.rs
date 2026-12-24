//! Definition registration: turns parsed items into the interpreter's tables.

use super::engine::*;
use super::error::RuntimeError;
use crate::parser::{
    EnumVariantData, FunctionDecl, ImplBlock, Item, Program, TraitMethod, Type,
};
use std::cell::OnceCell;
use std::rc::Rc;

pub(crate) fn base_type_name(n: &str) -> String {
    let b = n.split('<').next().unwrap_or(n).trim().trim_start_matches('&').trim_start_matches("mut ").trim();
    match b {
        "int" => "i64".to_string(),
        "uint" => "u64".to_string(),
        "float" => "f64".to_string(),
        "string" | "str" => "String".to_string(),
        other => other.to_string(),
    }
}

/// Every package (its crate root module) that adds a method, with the method.
type ExtensionProviders = Vec<(usize, Rc<FuncDef>)>;

/// Extension methods: an inherent `impl T` that a package other than `T`'s own declares (the compiled build lowers it to
/// an extension trait). The type's own inherent method always wins; among extension methods only those of the calling
/// module's own package and of the packages it imports (`use pkg::..`) are candidates, and two of them is an ambiguity,
/// never a pick (WJ0223, the rule `resolve::ExtensionCall` gives `wj check` and the loader).
#[derive(Default)]
pub(crate) struct Extensions {
    /// The module that declares each struct and enum key.
    pub(crate) type_modules: std::collections::HashMap<String, usize>,
    /// `(type key, method)` -> every package (its crate root module) that adds the method, with the method.
    pub(crate) methods: std::collections::HashMap<(String, String), ExtensionProviders>,
    /// Keys of `Interpreter::methods` that hold an extension method (no own inherent method of that name).
    pub(crate) keys: std::collections::HashSet<(String, String)>,
    /// Module -> the crate names its `use` declarations import from.
    pub(crate) imports: std::collections::HashMap<usize, std::collections::HashSet<String>>,
}

impl Interpreter {
    /// Is `module` (a body-level `use` overlay is its base module) allowed to call the extension methods of the
    /// package rooted at `package`: its own package, or one it imports?
    fn extension_visible(&self, module: usize, package: usize) -> bool {
        let mut m = module;
        while let Some(f) = self.modules[m].fallback {
            m = f;
        }
        self.crate_root_module(m) == package
            || self
                .extensions
                .imports
                .get(&m)
                .is_some_and(|crates| crates.contains(&self.modules[package].name))
    }

    /// The extension method `recv.method()` calls from the running module: `Ok(None)` when no visible package adds it,
    /// `Err` naming the packages when two or more do.
    pub(crate) fn visible_extension(
        &self,
        key: &(String, String),
    ) -> Result<Option<Rc<FuncDef>>, Vec<String>> {
        let module = self.scope.module;
        let mut found: Vec<&(usize, Rc<FuncDef>)> = Vec::new();
        for c in self.extensions.methods.get(key).into_iter().flatten() {
            if self.extension_visible(module, c.0) && !found.iter().any(|f| f.0 == c.0) {
                found.push(c);
            }
        }
        match found.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(one.1.clone())),
            many => Err(many
                .iter()
                .map(|(p, _)| {
                    self.crate_name_of(*p)
                        .unwrap_or_else(|| self.modules[*p].name.clone())
                })
                .collect()),
        }
    }

    /// Record, for every module, the crate names its `use` declarations import from (extension method visibility).
    pub(crate) fn note_extension_imports(
        &mut self,
        resolved: &crate::resolve::ResolvedProgram<'_>,
        module_ids: &std::collections::HashMap<crate::resolve::DefId, usize>,
    ) {
        if self.extensions.methods.is_empty() {
            return;
        }
        for (def, scope) in &resolved.collected.modules {
            let Some(&m) = module_ids.get(def) else {
                continue;
            };
            let crates: std::collections::HashSet<String> = scope
                .uses
                .iter()
                .filter_map(|u| u.segments.first().cloned())
                .collect();
            self.extensions.imports.insert(m, crates);
        }
    }
}

fn has_copy_derive(decl: &crate::parser::StructDecl<'static>) -> bool {
    decl.decorators.iter().any(|d| {
        d.name == "derive"
            && d.arguments.iter().any(|(k, v)| {
                k == "Copy"
                    || matches!(v, crate::parser::Expression::Identifier { name, .. } if name == "Copy")
            })
    })
}

/// The traits a struct lists in `@derive(..)` / `@auto(..)` (the same reading as the Rust backend's derive list).
fn derived_traits(decl: &crate::parser::StructDecl<'static>) -> Vec<String> {
    use crate::parser::{DecoratorKind, Expression};
    fn walk(e: &Expression<'_>, out: &mut Vec<String>) {
        match e {
            Expression::Identifier { name, .. } => out.push(name.rsplit("::").next().unwrap_or(name).to_string()),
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

impl Interpreter {
    pub(crate) fn func_from_decl(
        &self,
        decl: &'static FunctionDecl<'static>,
        module: usize,
        self_ty: Option<&str>,
        impl_params: &[crate::parser::TypeParam],
    ) -> Rc<FuncDef> {
        let qual: Rc<str> = match self_ty {
            Some(t) => Rc::from(format!("{}::{}", t, decl.name)),
            None => Rc::from(decl.name.as_str()),
        };
        Rc::new(FuncDef {
            name: decl.name.clone(),
            qual,
            params: &decl.parameters,
            ret: decl.return_type.as_ref(),
            body: &decl.body,
            module,
            self_ty: self_ty.map(Rc::from),
            decorators: &decl.decorators,
            is_extern: decl.is_extern,
            is_pub: decl.is_pub,
            is_async: decl.is_async,
            type_params: impl_params.iter().chain(decl.type_params.iter()).map(|p| p.name.clone()).collect(),
            mutated: OnceCell::new(),
            self_mutated: OnceCell::new(),
            bound_trait: None,
        })
    }

    fn func_from_trait_default(
        &self,
        m: &'static TraitMethod<'static>,
        module: usize,
        self_ty: &str,
        trait_key: &str,
    ) -> Option<Rc<FuncDef>> {
        let body = m.body.as_ref()?;
        Some(Rc::new(FuncDef {
            name: m.name.clone(),
            qual: Rc::from(format!("{}::{}", self_ty, m.name)),
            params: &m.parameters,
            ret: m.return_type.as_ref(),
            body,
            module,
            self_ty: Some(Rc::from(self_ty)),
            decorators: &[],
            is_extern: false,
            is_pub: true,
            is_async: false,
            type_params: Vec::new(),
            mutated: OnceCell::new(),
            self_mutated: OnceCell::new(),
            bound_trait: Some(Rc::from(trait_key)),
        }))
    }

    /// Register every item of `program` into module `module`.
    pub fn load_program(
        &mut self,
        module: usize,
        program: &'static Program<'static>,
    ) -> Result<(), RuntimeError> {
        // `std::arena` (ADR-0025): the compiler's feature gate and escape check apply here too.
        crate::analyzer::arena_escape::gate(program).map_err(|e| RuntimeError::new(super::error::ErrorKind::Semantic, e))?;
        crate::analyzer::task_structure::gate(program).map_err(|e| RuntimeError::new(super::error::ErrorKind::Semantic, e))?;
        crate::analyzer::for_in_mutation::gate(program).map_err(|e| RuntimeError::new(super::error::ErrorKind::Semantic, e))?;
        self.note_duplicate_types(&[(self.module_path_string(module), &program.items)]);
        self.programs.insert(module, program);
        self.register_items(module, &program.items)?;
        self.finish_registration()?;
        Ok(())
    }

    pub(crate) fn register_items(
        &mut self,
        module: usize,
        items: &'static [Item<'static>],
    ) -> Result<(), RuntimeError> {
        // definitions changed (REPL, lazily loaded modules): cached call resolutions may be stale
        self.call_cache.clear();
        for item in items {
            match item {
                Item::Function { decl, .. } => {
                    let f = self.func_from_decl(decl, module, None, &[]);
                    self.modules[module].funcs.insert(decl.name.clone(), f);
                }
                Item::Struct { decl, .. } => {
                    let tuple = decl.tuple_fields.is_some();
                    let fields: Vec<(&'static str, Type)> = if let Some(tf) = &decl.tuple_fields {
                        // tuple-struct field names are leaked once at registration
                        tf.iter()
                            .enumerate()
                            .map(|(i, t)| (&*Box::leak(i.to_string().into_boxed_str()), t.clone()))
                            .collect()
                    } else {
                        decl.fields.iter().map(|f| (f.name.as_str(), f.field_type.clone())).collect()
                    };
                    let rc_fields = fields.iter().map(|(n, _)| Rc::from(*n)).collect();
                    let wire: Vec<&'static str> = if tuple {
                        fields.iter().map(|(n, _)| *n).collect()
                    } else {
                        decl.fields
                            .iter()
                            .map(|f| crate::parser::json_rename(&f.decorators).map_or(f.name.as_str(), |w| &*Box::leak(w.into_boxed_str())))
                            .collect()
                    };
                    let allow_unknown = crate::parser::json_allows_unknown(&decl.decorators);
                    let key = self.declared_type_key(module, &decl.name);
                    self.extensions.type_modules.insert(key.clone(), module);
                    for tr in derived_traits(decl) {
                        self.declared_traits.insert((key.clone(), tr));
                    }
                    self.structs.insert(
                        key.clone(),
                        StructDef {
                            module,
                            fields: fields.into(),
                            rc_name: Rc::from(key.as_str()),
                            rc_fields,
                            tuple,
                            copy: has_copy_derive(decl),
                            wire: wire.into(),
                            allow_unknown,
                        },
                    );
                }
                Item::Enum { decl, .. } => {
                    let variants = decl
                        .variants
                        .iter()
                        .map(|v| VariantDef {
                            name: v.name.as_str(),
                            kind: match &v.data {
                                EnumVariantData::Unit => VariantKind::Unit,
                                EnumVariantData::Tuple(ts) => VariantKind::Tuple(ts.clone()),
                                EnumVariantData::Struct(fs) => VariantKind::Struct(
                                    fs.iter().map(|(n, t)| (n.as_str(), t.clone())).collect(),
                                ),
                            },
                        })
                        .collect::<Vec<VariantDef>>();
                    let rc_variants = variants.iter().map(|v| Rc::from(v.name)).collect();
                    let key = self.declared_type_key(module, &decl.name);
                    self.extensions.type_modules.insert(key.clone(), module);
                    self.enums.insert(
                        key.clone(),
                        EnumDef {
                            module,
                            variants,
                            rc_name: Rc::from(key.as_str()),
                            rc_variants,
                        },
                    );
                }
                Item::Trait { decl, .. } => {
                    let key = self.declared_type_key(module, &decl.name);
                    self.traits.insert(key.clone(), TraitDef { supertraits: decl.supertraits.clone() });
                    // default bodies run in the trait's module: its names, not the implementor's
                    self.trait_methods.insert(key, (module, decl.methods.iter().collect()));
                }
                Item::Impl { block, .. } => {
                    if self.project_loading {
                        // keyed once every `use` is bound (`project.rs`): its type and trait may be imported names
                        self.deferred_impls.push((module, block));
                    } else {
                        self.register_impl(module, block);
                    }
                }
                Item::Const { name, value, type_, .. } | Item::Static { name, value, type_, .. } => {
                    self.modules[module].consts.insert(name.clone(), value);
                    self.modules[module].const_types.insert(name.clone(), type_);
                    if matches!(item, Item::Const { .. }) {
                        self.modules[module].const_values.insert(name.clone());
                    }
                }
                Item::TypeAlias { name, target, .. } => {
                    self.type_aliases.insert(name.clone(), target.clone());
                }
                Item::Mod { name, items, .. } => {
                    // `mod x` (file module) reuses the module the loader created for `x.wj`;
                    // `mod x { ... }` is an inline module of this file.
                    let child = match self.modules[module].children.get(name) {
                        Some(&c) => c,
                        None if items.is_empty() => match self.load_child_module(module, name)? {
                            Some(c) => c,
                            None => self.inline_module(module, name),
                        },
                        None => self.inline_module(module, name),
                    };
                    self.register_items(child, items)?;
                }
                Item::Use { path, alias, .. } => {
                    self.register_use(module, path, alias.as_deref())?;
                }
                Item::Macro { expr, .. } => {
                    // ADR-0014: the language has no macros; a top-level invocation is never silently skipped
                    let name = match expr {
                        crate::parser::Expression::MacroInvocation { name, .. } => name.as_str(),
                        _ => "?",
                    };
                    return Err(RuntimeError::new(
                        crate::interpreter::error::ErrorKind::Unsupported,
                        format!("top-level macro invocation `{}!` (Windjammer has no macros)", name),
                    ));
                }
                Item::ExternLet { .. } | Item::BoundAlias { .. } => {}
            }
        }
        Ok(())
    }

    fn inline_module(&mut self, parent: usize, name: &str) -> usize {
        let file = self.modules[parent].file.clone();
        let child = self.new_module(name, file, Some(parent));
        self.modules[parent].children.insert(name.to_string(), child);
        child
    }

    pub(crate) fn new_module(
        &mut self,
        name: &str,
        file: std::path::PathBuf,
        parent: Option<usize>,
    ) -> usize {
        self.modules.push(Module::new(name, file, parent));
        self.modules.len() - 1
    }

    /// Register one `impl` block of `module`: its methods, keyed by the type and the trait its names denote through the
    /// module's scope (`use`, `as`, qualified paths), so the module's imports must be bound first.
    pub(crate) fn register_impl(&mut self, module: usize, block: &'static ImplBlock<'static>) {
        let ty = self.type_key(module, &base_type_name(&block.type_name)).to_string();
        // the trait this block implements, keyed as its declaration is (`type_keys.rs`)
        let tr_key = block.trait_name.as_deref().map(|tr| self.trait_key(module, tr));
        if block.trait_name.as_deref() == Some("Drop") {
            self.drop_types.insert(ty.clone());
        }
        // an inherent impl a package adds to another package's type (`Extensions`)
        let package = self.crate_root_module(module);
        let extends = tr_key.is_none()
            && self
                .extensions
                .type_modules
                .get(&ty)
                .is_some_and(|&m| self.crate_root_module(m) != package);
        for func in &block.functions {
            let f = self.func_from_decl(func, module, Some(&ty), &block.type_params);
            if let (Some("From"), Some([src]), "from") =
                (block.trait_name.as_deref(), block.trait_type_args.as_deref(), func.name.as_str())
            {
                self.from_impls.entry(ty.clone()).or_default().push((src.clone(), f.clone()));
            }
            if block.trait_name.as_deref().is_some_and(crate::type_classification::is_consuming_operator_trait) {
                let rhs = block
                    .trait_type_args
                    .as_deref()
                    .and_then(|a| a.first().cloned())
                    .unwrap_or_else(|| Type::Custom(block.type_name.clone()));
                self.op_impls.entry((ty.clone(), func.name.clone())).or_default().push((rhs, f.clone()));
            }
            if let Some(tr) = &tr_key {
                // trait-qualified key disambiguates e.g. Display::fmt vs Debug::fmt
                self.methods.insert((ty.clone(), format!("{}::{}", tr, func.name)), f.clone());
                self.methods.entry((ty.clone(), func.name.clone())).or_insert(f);
            } else if extends {
                let key = (ty.clone(), func.name.clone());
                self.extensions
                    .methods
                    .entry(key.clone())
                    .or_default()
                    .push((package, f.clone()));
                if !self.methods.contains_key(&key) {
                    self.methods.insert(key.clone(), f);
                    self.extensions.keys.insert(key);
                }
            } else {
                // the type's own method: it wins over any extension registered before it
                let key = (ty.clone(), func.name.clone());
                self.extensions.keys.remove(&key);
                self.methods.insert(key, f);
            }
        }
        if let Some(tr) = tr_key {
            self.trait_impls.push((ty.clone(), tr.clone()));
            self.declared_traits.insert((ty.clone(), tr));
        }
    }

    /// After all definitions are known: fill trait default methods, compute mutating-method names.
    pub(crate) fn finish_registration(&mut self) -> Result<(), RuntimeError> {
        if let Some(t) = self.drop_types.iter().find(|t| !self.structs.contains_key(*t)) {
            return Err(RuntimeError::new(
                crate::interpreter::error::ErrorKind::Unsupported,
                format!("`impl Drop for {}`: only structs can have destructors in the interpreter", t),
            ));
        }
        // supertrait defaults are inherited by the implementor only if it implements them itself
        let impls = self.trait_impls.clone();
        for (ty, tr) in impls {
            let Some((trait_module, ms)) = self.trait_methods.get(&tr).cloned() else { continue };
            for m in ms {
                // the trait-qualified key: two traits of one type may both provide a default of this name
                let qualified = (ty.clone(), format!("{}::{}", tr, m.name));
                if self.methods.contains_key(&qualified) {
                    continue;
                }
                if let Some(f) = self.func_from_trait_default(m, trait_module, &ty, &tr) {
                    self.methods.insert(qualified, f.clone());
                    self.methods.entry((ty.clone(), m.name.clone())).or_insert(f);
                }
            }
        }
        self.trait_impls.clear();
        Ok(())
    }
}
