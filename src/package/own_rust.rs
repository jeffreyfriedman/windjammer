//! The Rust modules of a hybrid package (a `wj.toml` next to a `Cargo.toml` whose `lib.rs` declares `mod x;`) that
//! its `.wj` sources name as `crate::x`, found and turned into surfaces.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Every `.wj` file of a package (not build output, caches or hidden directories).
pub(crate) fn wj_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if p.is_dir() {
                if depth < 8 && !name.starts_with('.') && !matches!(name.as_str(), "build" | "target" | "node_modules" | "out" | "gen") {
                    walk(&p, out, depth + 1);
                }
            } else if name.ends_with(".wj") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out, 0);
    out
}

/// `mod X;` items of a Cargo library root that are Rust files: `(X, file)`.
pub(crate) fn rust_modules(lib: &Path) -> Vec<(String, PathBuf)> {
    let Ok(text) = std::fs::read_to_string(lib) else { return Vec::new() };
    let Ok(file) = syn::parse_file(&text) else { return Vec::new() };
    let base = lib.parent().unwrap_or(Path::new("."));
    let mut out = Vec::new();
    for item in &file.items {
        let syn::Item::Mod(m) = item else { continue };
        if m.content.is_some() {
            continue;
        }
        let name = m.ident.to_string();
        let attr_path = m.attrs.iter().find_map(|a| match &a.meta {
            syn::Meta::NameValue(nv) if nv.path.is_ident("path") => match &nv.value {
                syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => Some(base.join(s.value())),
                _ => None,
            },
            _ => None,
        });
        let file = attr_path.or_else(|| [base.join(format!("{name}.rs")), base.join(&name).join("mod.rs")].into_iter().find(|p| p.is_file()));
        if let Some(f) = file.filter(|f| f.is_file()) {
            out.push((name, f));
        }
    }
    out
}

/// Does any text name `crate::<module>` (followed by `::` or the end of the path)?
pub(crate) fn names_module(texts: &[String], module: &str) -> bool {
    let needle = format!("crate::{module}");
    texts.iter().any(|t| {
        t.match_indices(&needle).any(|(i, _)| {
            let before = t[..i].chars().next_back();
            let after = t[i + needle.len()..].chars().next();
            before.is_none_or(|c| !(c.is_alphanumeric() || c == '_')) && after.is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        })
    })
}

/// The top-level modules of the crate a Rust file reaches through `crate::<module>` paths: `use crate::a::{B, C}`,
/// `use crate::a::*`, `use crate::{a, b::c}`, `pub use`, renames, and `crate::a::f()` path expressions. Decided from
/// the parsed items, so comments and string literals do not count. A file that does not parse names nothing.
pub(crate) fn crate_modules_used(file: &Path) -> BTreeSet<String> {
    use syn::visit::Visit;
    struct Uses(BTreeSet<String>);
    impl Uses {
        fn tree(&mut self, t: &syn::UseTree, in_crate: bool) {
            match t {
                syn::UseTree::Path(p) if !in_crate && p.ident == "crate" => {
                    self.tree(&p.tree, true)
                }
                syn::UseTree::Path(p) if in_crate => {
                    self.0.insert(p.ident.to_string());
                }
                syn::UseTree::Name(n) if in_crate => {
                    self.0.insert(n.ident.to_string());
                }
                syn::UseTree::Rename(r) if in_crate => {
                    self.0.insert(r.ident.to_string());
                }
                syn::UseTree::Group(g) => g.items.iter().for_each(|i| self.tree(i, in_crate)),
                _ => {}
            }
        }
    }
    impl<'ast> Visit<'ast> for Uses {
        fn visit_item_use(&mut self, i: &'ast syn::ItemUse) {
            self.tree(&i.tree, false);
        }
        fn visit_path(&mut self, p: &'ast syn::Path) {
            if p.segments.len() >= 2 && p.segments[0].ident == "crate" {
                self.0.insert(p.segments[1].ident.to_string());
            }
            syn::visit::visit_path(self, p);
        }
    }
    let mut v = Uses(BTreeSet::new());
    if let Some(parsed) = std::fs::read_to_string(file)
        .ok()
        .and_then(|t| syn::parse_file(&t).ok())
    {
        v.visit_file(&parsed);
    }
    v.0
}

/// The modules a `.wj` use path names as `crate::<module>`: `["crate", "m", "f"]` or `["crate::m::{A, B}"]`.
pub(crate) fn wj_use_module(path: &[String]) -> Vec<String> {
    let ident = |s: &str| -> Option<String> {
        let id: String = s
            .trim()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        (!id.is_empty()).then_some(id)
    };
    let (first, rest) = match path {
        [first, rest @ ..] => (first.as_str(), rest),
        [] => return Vec::new(),
    };
    if first == "crate" {
        return rest.first().and_then(|m| ident(m)).into_iter().collect();
    }
    let Some(tail) = first.strip_prefix("crate::") else {
        return Vec::new();
    };
    match tail.strip_prefix('{') {
        // `crate::{a, b::c}`: the leading name of each member
        Some(group) => group
            .trim_end_matches('}')
            .split(',')
            .filter_map(ident)
            .collect(),
        None => ident(tail).into_iter().collect(),
    }
}

/// The Rust half of one package, if it has one the program reaches.
/// The surfaces of the Rust modules (`crate::<module>`) of the package at `dir`, by module name: what the compiled
/// build needs to type the `.wj` call sites. Modules that cannot be generated are left out.
pub(crate) fn own_rust_surfaces(dir: &Path) -> Vec<(String, crate::package::rust_surface::Surface)> {
    let Ok(cargo) = std::fs::read_to_string(dir.join("Cargo.toml")).map_err(|_| ()).and_then(|t| t.parse::<toml::Value>().map_err(|_| ())) else { return Vec::new() };
    let lib_rel = cargo.get("lib").and_then(|l| l.get("path")).and_then(|p| p.as_str()).unwrap_or("src/lib.rs").to_string();
    let src_root = if dir.join("src").is_dir() { dir.join("src") } else { dir.to_path_buf() };
    let texts: Vec<String> = wj_files(dir).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
    let mut out = Vec::new();
    for (module, file) in rust_modules(&dir.join(lib_rel)) {
        let wj_module = src_root.join(format!("{module}.wj")).is_file() || src_root.join(&module).join("mod.wj").is_file();
        let Some(parent) = file.parent() else { continue };
        if module == "ffi" || wj_module || !names_module(&texts, &module) {
            continue;
        }
        let source = crate::package::rust_surface_gen::CrateSource {
            name: module.clone(),
            package: module.clone(),
            version: "0.0.0".into(),
            dir: parent.to_path_buf(),
            lib: file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            features: BTreeSet::new(),
        };
        let Ok(generated) = crate::package::rust_surface_gen::generate(&source) else { continue };
        let text = crate::package::rust_surface_gen::render(&generated, crate::package::rust_surface_gen::Mode::Cache, None);
        out.push((module, crate::package::rust_surface::parse_surface(&source.name, file.clone(), text)));
    }
    out
}
