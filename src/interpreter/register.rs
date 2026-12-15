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
                    for tr in derived_traits(decl) {
                        self.declared_traits.insert((key.clone(), tr));
                    }
                    self.structs.insert(
                        key.clone(),
                        StructDef {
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
                    self.enums.insert(key.clone(), EnumDef { variants, rc_name: Rc::from(key.as_str()), rc_variants });
                }
                Item::Trait { decl, .. } => {
                    let key = self.declared_type_key(module, &decl.name);
                    self.traits.insert(key.clone(), TraitDef { supertraits: decl.supertraits.clone() });
                    // default bodies run in the trait's module: its names, not the implementor's
                    self.trait_home.insert(key.clone(), module);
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
                self.note_trait_provides(&ty, &func.name, tr);
            } else {
                self.inherent_methods.insert((ty.clone(), func.name.clone()));
                self.methods.insert((ty.clone(), func.name.clone()), f);
            }
        }
        if let Some(tr) = tr_key {
            self.trait_impls.push((ty.clone(), tr.clone()));
            self.declared_traits.insert((ty.clone(), tr));
        }
    }

    /// Trait `tr` provides method `method` for type `ty`; two traits doing so make a bare call ambiguous (E0034).
    fn note_trait_provides(&mut self, ty: &str, method: &str, tr: &str) {
        let traits = self.method_traits.entry((ty.to_string(), method.to_string())).or_default();
        if !traits.iter().any(|t| t == tr) {
            traits.push(tr.to_string());
        }
        if traits.len() > 1 {
            self.ambiguous_methods.insert((ty.to_string(), method.to_string()));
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
                    self.note_trait_provides(&ty, &m.name, &tr);
                    self.methods.insert(qualified, f.clone());
                    self.methods.entry((ty.clone(), m.name.clone())).or_insert(f);
                }
            }
        }
        self.trait_impls.clear();
        Ok(())
    }
}
