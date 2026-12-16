//! Inherent `impl T` on a type that another package declares, lowered to a generated extension trait.
//!
//! Rust accepts an inherent impl only in the crate that declares the type (E0116), but Windjammer lets any package
//! add methods to a dependency's type (the interpreter always has). The block is emitted as
//! `pub trait TExt_<module> { fn m(..); }` plus `impl TExt_<module> for T { .. }`: every method keeps the signature
//! and body the inherent path generated (ownership, widths and clones are decided once, before this split).
//! Callers in the same crate see the trait through the generated `mod.rs` glob re-exports; callers in other packages
//! get a `use dep::module::Trait as _;` from the dependency's `metadata.json` (`extension_traits`).

use std::collections::HashSet;

use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::ImplBlock;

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
    /// The dependency type an inherent impl block extends, or `None` when the block is a local type's own impl.
    pub(super) fn dependency_impl_target(&self, block: &ImplBlock<'ast>) -> Option<String> {
        if block.trait_name.is_some() || block.is_extern {
            return None;
        }
        dependency_impl_base(&self.idiom.dependency_imported_types, &self.idiom.dependency_crates, &block.type_name)
    }

    /// Name of the generated trait: `<Type>Ext_<module path>`, numbered from the second block for the same type.
    pub(super) fn extension_trait_name(&mut self, base: &str) -> String {
        let module = self
            .library_source_root
            .as_ref()
            .and_then(|root| crate::analyzer::type_collector::wj_file_to_module_path(root, &self.current_wj_file))
            .filter(|m| !m.is_empty())
            .map(|m| m.join("_"))
            .or_else(|| self.current_wj_file.file_stem().and_then(|s| s.to_str()).map(str::to_string))
            .unwrap_or_default();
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
