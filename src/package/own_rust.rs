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

/// The Cargo library root of the package at `dir` (`[lib] path`, else `src/lib.rs`), if it has a `Cargo.toml`.
fn cargo_lib(dir: &Path) -> Option<PathBuf> {
    let cargo: toml::Value = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?.parse().ok()?;
    Some(dir.join(cargo.get("lib").and_then(|l| l.get("path")).and_then(|p| p.as_str()).unwrap_or("src/lib.rs")))
}

/// Does the package at `dir` have a Windjammer module `module` at its source root? It wins over a Rust module of that name.
fn is_wj_module(dir: &Path, module: &str) -> bool {
    let src_root = if dir.join("src").is_dir() { dir.join("src") } else { dir.to_path_buf() };
    src_root.join(format!("{module}.wj")).is_file() || src_root.join(module).join("mod.wj").is_file()
}

/// Is `crate::<module>` of the package at `dir` hand-written Rust: a file module its Cargo library root declares, or its `ffi` directory?
pub(crate) fn is_rust_module(dir: &Path, module: &str) -> bool {
    let declared = || cargo_lib(dir).is_some_and(|lib| rust_modules(&lib).iter().any(|(name, _)| name == module));
    let ffi_dir = || module == "ffi" && [dir.join("ffi"), dir.join("src").join("ffi")].iter().any(|d| d.join("mod.rs").is_file());
    !is_wj_module(dir, module) && (declared() || ffi_dir())
}

/// The Rust half of one package, if it has one the program reaches.
/// The surfaces of the Rust modules (`crate::<module>`) of the package at `dir`, by module name: what the compiled
/// build needs to type the `.wj` call sites. Modules that cannot be generated are left out.
pub(crate) fn own_rust_surfaces(dir: &Path) -> Vec<(String, crate::package::rust_surface::Surface)> {
    let Some(lib) = cargo_lib(dir) else { return Vec::new() };
    let texts: Vec<String> = wj_files(dir).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
    let mut out = Vec::new();
    for (module, file) in rust_modules(&lib) {
        let Some(parent) = file.parent() else { continue };
        if module == "ffi" || is_wj_module(dir, &module) || !names_module(&texts, &module) {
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
