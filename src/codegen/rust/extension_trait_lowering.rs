//! Inherent `impl T` on a type that another package declares, lowered to a generated extension trait.
//!
//! Rust accepts an inherent impl only in the crate that declares the type (E0116), but Windjammer lets any package
//! add methods to a dependency's type (the interpreter always has). The block is emitted as
//! `pub trait TExt_<module> { fn m(..); }` plus `impl TExt_<module> for T { .. }`: every method keeps the signature
//! and body the inherent path generated (ownership, widths and clones are decided once, before this split).
//! Every other module of the same package imports the trait (`use super::..::Trait as _;`, subdirectory modules too);
//! a file of another package imports `use dep::module::Trait as _;` (from the dependency's `metadata.json`,
//! `extension_traits`) only for the dependencies it imports from. That is the rule both engines share: the type's own
//! inherent method wins, and only the calling module's own package and the packages it imports add methods
//! (`resolve::ExtensionCall`; two of them answering one call is WJ0223).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::codegen::rust::generator::CodeGenerator;
use crate::analyzer::AnalyzedFunction;
use crate::parser::{ImplBlock, Item, Program};

/// The doc line above every generated extension trait: `metadata.json` lists the traits found by it.
pub(crate) const EXTENSION_TRAIT_MARKER: &str = "/// wj-extension-trait: methods a package adds to a dependency's type";

/// The type an inherent impl extends when that type is imported from a declared dependency crate and not declared
/// in the file: `Graph` for `impl Graph<T>`, or for a path-qualified target `dep::m::Graph`.
pub(crate) fn dependency_impl_base(
    imported: &HashSet<String>,
    dependency_crates: &HashSet<String>,
    type_name: &str,
) -> Option<String> {
    let head = type_name.split('<').next().unwrap_or(type_name).trim();
    if head.contains("::") {
        let first = head.split("::").next().unwrap_or("");
        let last = head.rsplit("::").next().unwrap_or(head);
        return dependency_crates.contains(first).then(|| last.to_string());
    }
    imported.contains(head).then(|| head.to_string())
}

/// Type names `program` imports from a declared dependency crate (`use dep::m::T`, `use dep::m::T as U`) and does not
/// declare itself (a type the file declares is its own, whatever it imports under the same name).
pub(crate) fn dependency_imported_types(
    program: &Program<'_>,
    dependency_crates: &HashSet<String>,
) -> HashSet<String> {
    let mut out = HashSet::new();
    for item in &program.items {
        let Item::Use { path, alias, .. } = item else {
            continue;
        };
        let Some(n) = alias.as_ref().or(path.last()).filter(|n| n.as_str() != "*") else {
            continue;
        };
        // a declared dependency crate is never `std`, `crate`, `self` or `super`
        if path.len() >= 2
            && n.chars().next().is_some_and(char::is_uppercase)
            && dependency_crates.contains(path[0].as_str())
        {
            out.insert(n.clone());
        }
    }
    for item in &program.items {
        match item {
            Item::Struct { decl, .. } => out.remove(&decl.name),
            Item::Enum { decl, .. } => out.remove(&decl.name),
            Item::Trait { decl, .. } => out.remove(&decl.name),
            Item::TypeAlias { name, .. } | Item::BoundAlias { name, .. } => out.remove(name),
            _ => false,
        };
    }
    out
}

/// The dependency type each inherent impl block of `program` extends, in item order (one entry per block).
pub(crate) fn extended_dependency_types(
    program: &Program<'_>,
    imported: &HashSet<String>,
    dependency_crates: &HashSet<String>,
) -> Vec<String> {
    let block_base = |item: &Item<'_>| match item {
        Item::Impl { block, .. } if block.trait_name.is_none() && !block.is_extern => {
            dependency_impl_base(imported, dependency_crates, &block.type_name)
        }
        _ => None,
    };
    program.items.iter().filter_map(block_base).collect()
}

/// The names of the extension traits `program` declares (as [`CodeGenerator::extension_trait_name`] gives them): `module` is
/// the file's module path joined with `_`.
pub(crate) fn file_extension_traits(
    program: &Program<'_>,
    dependency_crates: &HashSet<String>,
    module: &str,
) -> Vec<String> {
    let imported = dependency_imported_types(program, dependency_crates);
    let bases = extended_dependency_types(program, &imported, dependency_crates);
    let mut names = Vec::new();
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for base in &bases {
        let total = bases.iter().filter(|b| *b == base).count();
        let n = seen.entry(base.as_str()).or_insert(0);
        *n += 1;
        names.push(if total > 1 {
            format!("{base}Ext_{module}_{n}")
        } else {
            format!("{base}Ext_{module}")
        });
    }
    names
}

/// Whether `program` has an inherent impl, the only item an extension trait comes from.
pub(crate) fn has_inherent_impl(program: &Program<'_>) -> bool {
    program
        .items
        .iter()
        .any(|i| matches!(i, Item::Impl { block, .. } if block.trait_name.is_none()))
}

/// A file's module path below the package's source root; the crate root (`mod.wj`, `main.wj`, `lib.wj` at the root) is
/// the empty path.
fn package_module_path(root: &Path, file: &Path) -> Option<Vec<String>> {
    if !file.starts_with(root) {
        return None;
    }
    let segs =
        crate::analyzer::type_collector::wj_file_to_module_path(root, file).unwrap_or_default();
    // the package's entry file at the root (`mod.wj` has the empty path already; a bin entry is the crate root too)
    let crate_root = file.parent() == Some(root)
        && segs.len() <= 1
        && (segs.is_empty() || crate::module_system::project::is_crate_root_entry(file));
    Some(if crate_root { Vec::new() } else { segs })
}

/// A method split into the trait's declaration and the impl's definition.
struct MethodParts {
    /// Doc lines and the bodiless signature, `;`-terminated.
    declaration: String,
    /// The generated text with the visibility qualifier removed (a trait impl takes none).
    definition: String,
}

fn strip_visibility(sig: &str) -> &str {
    for vis in ["pub(crate) ", "pub(super) ", "pub(self) ", "pub "] {
        if let Some(rest) = sig.strip_prefix(vis) {
            return rest;
        }
    }
    sig
}

fn starts_fn_item(line: &str) -> bool {
    let rest = strip_visibility(line.trim_start());
    ["fn ", "async fn ", "const fn ", "unsafe fn ", "const unsafe fn ", "async unsafe fn "]
        .iter()
        .any(|p| rest.starts_with(p))
}

/// `mut x: T` is a pattern: a bodiless trait method may not declare one (the impl keeps it).
fn drop_parameter_mut(sig: &str) -> String {
    let mut out = String::with_capacity(sig.len());
    let mut skip_until = 0;
    for (i, c) in sig.char_indices() {
        if i < skip_until {
            continue;
        }
        if sig[i..].starts_with("mut ") && !sig[i + 4..].starts_with("self") {
            let prev = out.trim_end().chars().last();
            if matches!(prev, Some('(') | Some(',')) {
                skip_until = i + 4;
                continue;
            }
        }
        out.push(c);
    }
    out
}

fn split_method(text: &str) -> Option<MethodParts> {
    let mut offset = 0;
    let mut docs = String::new();
    let mut sig_start = None;
    for line in text.split_inclusive('\n') {
        if starts_fn_item(line) {
            sig_start = Some(offset);
            break;
        }
        if line.trim_start().starts_with("///") {
            docs.push_str(line.trim_start());
            if !docs.ends_with('\n') {
                docs.push('\n');
            }
        }
        offset += line.len();
    }
    let sig_start = sig_start?;
    let rest = &text[sig_start..];
    let mut depth = 0i32;
    let mut brace = None;
    for (i, c) in rest.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '{' if depth == 0 => {
                brace = Some(i);
                break;
            }
            ';' if depth == 0 => return None, // bodiless (extern): nothing to lower
            _ => {}
        }
    }
    let sig = rest[..brace?].trim_end();
    let indent_len = rest.len() - rest.trim_start().len();
    let sig = &sig[indent_len..];
    let bare = strip_visibility(sig);
    let declaration = format!("{docs}    {};\n", drop_parameter_mut(bare).replace('\n', "\n    "));
    let removed = sig.len() - bare.len();
    let mut definition = String::with_capacity(text.len());
    definition.push_str(&text[..sig_start + indent_len]);
    definition.push_str(&text[sig_start + indent_len + removed..]);
    Some(MethodParts { declaration, definition })
}

/// Type parameter names of a generics list: `<T: Clone, 'a, U>` gives `T`, `'a`, `U`.
fn generic_param_names(generics: &str) -> Vec<String> {
    let inner = generics.trim().trim_start_matches('<').trim_end_matches('>');
    let (mut depth, mut start) = (0i32, 0usize);
    let mut parts = Vec::new();
    for (i, c) in inner.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&inner[start..]);
    parts
        .into_iter()
        .map(|p| p.trim().split([':', '=']).next().unwrap_or("").trim().trim_start_matches("const ").to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

/// `impl<T> Target where W` as emitted: the generics list, `target` and `where` text it was built from.
fn header_generics(header: &str, target_and_where: &str) -> String {
    let head = header.strip_prefix("impl").unwrap_or(header);
    head.strip_suffix(target_and_where).unwrap_or("").trim().to_string()
}

/// Lower the emitted inherent impl (`header`, then the per-method texts) to trait plus impl. `None` when a method
/// cannot be split (the caller keeps the inherent impl, which rustc then reports as before).
pub(crate) fn lower_inherent_impl(
    trait_name: &str,
    header: &str,
    target_and_where: &str,
    target: &str,
    methods: &[String],
    public: bool,
) -> Option<String> {
    let generics = header_generics(header, target_and_where);
    let names = generic_param_names(&generics);
    let applied = if names.is_empty() { String::new() } else { format!("<{}>", names.join(", ")) };
    let parts: Vec<MethodParts> = methods.iter().map(|m| split_method(m)).collect::<Option<_>>()?;

    let vis = if public { "pub " } else { "" };
    let mut out = String::new();
    out.push_str(&format!("{EXTENSION_TRAIT_MARKER}\n#[allow(non_camel_case_types)]\n"));
    out.push_str(&format!("{vis}trait {trait_name}{generics} {{\n"));
    for p in &parts {
        out.push_str(&p.declaration);
    }
    out.push_str("}\n");
    out.push_str(&format!("impl{generics} {trait_name}{applied} for {target}"));
    out.push_str(&target_and_where[target.len()..]);
    out.push_str(" {\n");
    for p in &parts {
        out.push_str(&p.definition);
        if !p.definition.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push('}');
    Some(out)
}

impl<'ast> CodeGenerator<'ast> {
    /// The extension traits of the dependencies this file imports from (`use dep::..`): a dependency it does not import
    /// adds no method here.
    fn imported_dependency_traits(&self, program: &Program<'_>) -> Vec<String> {
        let imported: HashSet<&str> = program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Use { path, .. } => path.first().map(String::as_str),
                _ => None,
            })
            .collect();
        let mut paths = self.signature_registry.dependency_extension_traits();
        if let Some(global) = &self.global_signature_registry {
            paths.extend(global.dependency_extension_traits());
        }
        paths.retain(|p| {
            p.split("::")
                .next()
                .is_some_and(|dep| imported.contains(dep))
        });
        paths.sort();
        paths.dedup();
        paths
    }

    /// Whether other modules sit below this file's (the crate root, a `mod.wj`, a file declaring `mod x`). Their
    /// generated `use super::*` sees every import of this file, private and anonymous ones too.
    fn may_have_child_modules(&self, program: &Program<'_>) -> bool {
        self.idiom
            .package_module
            .as_ref()
            .is_some_and(Vec::is_empty)
            || self.current_wj_file.file_stem().is_some_and(|s| s == "mod")
            || program.items.iter().any(|i| matches!(i, Item::Mod { .. }))
    }

    /// The dependency trait imports of a file with child modules, one line per trait, for the start of every function
    /// body: which packages add methods is decided per calling module, so a child must not inherit its parent's.
    pub(super) fn function_scope_trait_imports(&self, program: &Program<'_>) -> String {
        if !self.may_have_child_modules(program) {
            return String::new();
        }
        self.imported_dependency_traits(program)
            .iter()
            .map(|path| format!("    #[allow(unused_imports)]\n    use {path} as _;\n"))
            .collect()
    }

    /// The file-level imports of the extension traits whose methods answer in this file: those of the dependencies this
    /// file imports from (unless its functions import them, [`Self::function_scope_trait_imports`]) and those the other
    /// modules of its own package declare (`super::`-relative, so subdirectory modules see them too).
    pub(super) fn extension_trait_imports(&self, program: &Program<'_>) -> String {
        let mut lines: Vec<String> = Vec::new();
        if let Some(here) = &self.idiom.package_module {
            // the crate root is a bin's `main.rs`, whose `crate::` paths are rewritten to name the package library
            // (`bin_main_against_lib`): the trait its glob import already brings, never a second copy
            let up = if here.is_empty() {
                "crate::".to_string()
            } else {
                "super::".repeat(here.len())
            };
            let traits = &self.idiom.package_extension_traits;
            for (module, name) in traits.iter().filter(|(m, _)| m != here) {
                let module: String = module.iter().map(|m| format!("{m}::")).collect();
                // By name, so it shadows the same-named trait of the package library that a bin's own copy of this
                // module sees through `use super::*` (`main.rs` globs the library): one trait answers, not two.
                // Module paths `a_b` and `a::b` give one trait name; those stay anonymous.
                let unique = traits.iter().filter(|(_, n)| n == name).count() == 1;
                let binding = if unique { "" } else { " as _" };
                lines.push(format!("use {up}{module}{name}{binding};"));
            }
        }
        if self.idiom.function_scope_imports.is_empty() {
            let dependencies = self.imported_dependency_traits(program);
            lines.extend(dependencies.iter().map(|path| format!("use {path} as _;")));
        }
        lines.sort();
        lines
            .iter()
            .map(|line| format!("#[allow(unused_imports)]\n{line}\n"))
            .collect()
    }

    /// The module this file is in the package being built, and the extension traits every file of the package declares.
    pub fn set_package_extension_traits(
        &mut self,
        module: Option<Vec<String>>,
        traits: Vec<(Vec<String>, String)>,
    ) {
        self.idiom.package_module = module;
        self.idiom.package_extension_traits = traits;
    }

    /// Multipass: the modules whose type names resolve where (`type_defining_modules`), and the extension traits every
    /// file of the package declares (`sources` and `programs` are the package's files, index for index).
    pub fn set_package_scope(
        &mut self,
        type_defining_modules: &std::collections::HashMap<String, Vec<Vec<String>>>,
        sources: &[(PathBuf, String)],
        programs: &[Program<'static>],
    ) {
        self.set_type_defining_modules(type_defining_modules.clone());
        let Some(root) = self.library_source_root.clone() else {
            return;
        };
        let here = package_module_path(&root, &self.current_wj_file);
        let deps = crate::module_system::project::find_manifest_dir(&root)
            .map(|dir| crate::module_system::project::dependency_crate_names(&dir))
            .unwrap_or_default();
        let mut traits = Vec::new();
        if deps.is_empty() {
            self.set_package_extension_traits(here, traits); // no dependency type to extend
            return;
        }
        for ((file, _), program) in sources.iter().zip(programs) {
            // only a file with an inherent impl can declare one (most files: no path or set work at all)
            if !has_inherent_impl(program) {
                continue;
            }
            let Some(module) = package_module_path(&root, file) else {
                continue;
            };
            let module_path = crate::analyzer::type_collector::wj_file_to_module_path(&root, file);
            // a bin's entry is a crate of its own: the package library its modules are built into cannot name it
            if module.is_empty()
                && module_path.is_some()
                && file.file_name().is_none_or(|n| n != "lib.wj")
            {
                continue;
            }
            let stem = module_path.unwrap_or_default().join("_");
            traits.extend(
                file_extension_traits(program, &deps, &stem)
                    .into_iter()
                    .map(|t| (module.clone(), t)),
            );
        }
        self.set_package_extension_traits(here, traits);
    }

    /// Emit every method of `impl_block` (callee first) into `output`; returns each method's text.
    pub(super) fn emit_impl_methods(
        &mut self,
        impl_block: &ImplBlock<'ast>,
        analyzed: &[AnalyzedFunction<'ast>],
        output: &mut String,
    ) -> Vec<String> {
        let mut texts = Vec::new();
        for idx in Self::impl_functions_callee_first_order(&impl_block.functions) {
            let func = &impl_block.functions[idx];
            if let Some(analyzed_func) =
                analyzed.iter().find(|af| Self::analyzed_matches_impl_ast(af, func, &impl_block.trait_name))
            {
                let text = self.generate_function(analyzed_func);
                output.push_str(&text);
                output.push('\n');
                texts.push(text);
            }
        }
        texts
    }

    /// E0116: an inherent impl on a dependency's type becomes an extension trait. Rewrites the generated
    /// `output[header_start..]` in place; a local type's impl is left as it is.
    pub(super) fn lower_dependency_impl(
        &mut self,
        impl_block: &ImplBlock<'ast>,
        output: &mut String,
        header_start: usize,
        where_text: &str,
        method_texts: &[String],
    ) {
        let Some(base) = self.dependency_impl_target(impl_block) else { return };
        let header_end = output[header_start..].find(" {\n").map_or(output.len(), |i| header_start + i);
        let target = Self::rust_impl_target_name(&impl_block.type_name);
        let public = method_texts.iter().any(|m| m.contains("pub fn ") || m.contains("pub async fn "));
        let name = self.extension_trait_name(&base);
        if let Some(lowered) = lower_inherent_impl(
            &name,
            &output[header_start..header_end],
            &format!("{target}{where_text}"),
            &target,
            method_texts,
            public,
        ) {
            output.truncate(header_start);
            output.push_str(&lowered);
        }
    }

    /// The dependency type an inherent impl block extends, or `None` when the block is a local type's own impl.
    pub(super) fn dependency_impl_target(&self, block: &ImplBlock<'ast>) -> Option<String> {
        if block.trait_name.is_some() || block.is_extern {
            return None;
        }
        dependency_impl_base(&self.idiom.dependency_imported_types, &self.idiom.dependency_crates, &block.type_name)
    }

    /// Name of the generated trait: `<Type>Ext_<module path>`, numbered from the second block for the same type.
    pub(super) fn extension_trait_name(&mut self, base: &str) -> String {
        let module = self.current_caller_module_path().unwrap_or_default().replace("::", "_");
        let mut name = format!("{base}Ext_{module}");
        let total = self.idiom.extension_impl_counts.get(base).copied().unwrap_or(1);
        let seen = self.idiom.extension_impl_emitted.entry(base.to_string()).or_insert(0);
        *seen += 1;
        if total > 1 {
            name.push_str(&format!("_{seen}"));
        }
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_signature_and_strips_visibility() {
        let m = split_method("#[inline]\npub fn add(&mut self, mut n: i64) -> i64 {\n    n\n}\n").unwrap();
        assert_eq!(m.declaration, "    fn add(&mut self, n: i64) -> i64;\n");
        assert_eq!(m.definition, "#[inline]\nfn add(&mut self, mut n: i64) -> i64 {\n    n\n}\n");
    }

    #[test]
    fn keeps_mut_self_and_mut_references() {
        let m = split_method("pub fn f(mut self, g: &mut Vec<i64>) {\n}\n").unwrap();
        assert_eq!(m.declaration, "    fn f(mut self, g: &mut Vec<i64>);\n");
    }

    #[test]
    fn names_generic_parameters() {
        assert_eq!(generic_param_names("<T: Clone + Ord, 'a, U>"), vec!["T", "'a", "U"]);
        assert!(generic_param_names("").is_empty());
    }
}
