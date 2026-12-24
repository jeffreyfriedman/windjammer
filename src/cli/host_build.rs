//! Builds (once) and caches the host bridge library that lets the interpreter call `extern fn`s
//! implemented in the project's Rust (ADR-0020).
//!
//! Inputs are exactly what the compiled build links: the project's hand-written `.rs` files (project root
//! and source root, as `module_system::module_resolution` discovers them for `lib.rs`) and the
//! `wj.toml` Rust dependencies, rendered with the same `Cargo.toml` line generator. The crate is keyed by a
//! hash of all inputs; a cache hit costs one directory lookup, a miss one `cargo build --release`.

use crate::interpreter::host_bridge::{shim_source, ExternSig};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Hand-written Rust sources next to the program (`ffi.rs`, ...), excluding Cargo entry points.
pub fn rust_sources(project_root: &Path, source_root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in [project_root, source_root] {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        let mut v: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "rs"))
            .filter(|p| !matches!(p.file_name().and_then(|n| n.to_str()), Some("build.rs" | "main.rs" | "lib.rs" | "mod.rs")))
            .collect();
        v.sort();
        for p in v {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Linker symbols the project's Rust files export (any module depth, free fns and associated fns).
///
/// The bridge shim links by *symbol name*, so this collects what the linker sees: the fn (or static) ident for
/// `#[no_mangle]` / `#[unsafe(no_mangle)]`, and the string for `#[export_name = "x"]` / `#[unsafe(export_name = "x")]`.
/// A plain `pub fn abs` without either attribute does not define the symbol `abs`.
///
/// `None` means "unknown, build the bridge" (the safe path). That is the answer when a file does not parse, when
/// a file has an item-position macro invocation (it may generate exported symbols we cannot see), or when
/// `wj.toml` lists Rust `[dependencies]` (the bridge links them, and they may export symbols).
///
/// Limits: this is a syntactic scan. Symbols exported by `extern` blocks' `#[link_name]` are not interpreted;
/// `#[cfg(...)]`-gated items and `cfg_attr`-applied attributes count as exported (conservative).
pub fn exported_symbols(
    project_root: &Path,
    rust_files: &[PathBuf],
) -> Option<std::collections::HashSet<String>> {
    if !rust_dependency_lines(project_root).is_empty() {
        return None;
    }
    exported_symbols_in(rust_files)
}

/// Every meta an attribute can apply: looks through the `unsafe(...)` wrapper of edition-2024 style attributes and
/// through `cfg_attr(pred, a, b)`. The predicate is not evaluated: attributes behind a `cfg_attr` count as applied,
/// which can only make a symbol look exported (the safe side: the bridge is built).
fn attr_metas(attr: &syn::Attribute, out: &mut Vec<syn::Meta>) {
    let meta = if attr.path().is_ident("unsafe") {
        match attr.parse_args::<syn::Meta>() {
            Ok(m) => m,
            Err(_) => return,
        }
    } else {
        attr.meta.clone()
    };
    flatten_meta(meta, out);
}

fn flatten_meta(meta: syn::Meta, out: &mut Vec<syn::Meta>) {
    match &meta {
        syn::Meta::List(l) if l.path.is_ident("cfg_attr") => {
            let parts = l
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .unwrap_or_default();
            // the first part is the predicate; the rest are the attributes it applies
            for inner in parts.into_iter().skip(1) {
                flatten_meta(inner, out);
            }
        }
        syn::Meta::List(l) if l.path.is_ident("unsafe") => {
            if let Ok(inner) = l.parse_args::<syn::Meta>() {
                flatten_meta(inner, out);
            }
        }
        _ => out.push(meta),
    }
}

/// The symbol an item's attributes export, given the item's own ident.
fn attr_symbol(attrs: &[syn::Attribute], ident: &syn::Ident) -> Option<String> {
    let mut metas = Vec::new();
    for attr in attrs {
        attr_metas(attr, &mut metas);
    }
    let mut sym = None;
    for meta in metas {
        match meta {
            syn::Meta::Path(p) if p.is_ident("no_mangle") => {
                if sym.is_none() {
                    sym = Some(ident.to_string());
                }
            }
            syn::Meta::NameValue(nv) if nv.path.is_ident("export_name") => {
                if let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) = &nv.value
                {
                    // export_name wins over no_mangle's ident
                    sym = Some(s.value());
                }
            }
            _ => {}
        }
    }
    sym
}

fn exported_symbols_in(rust_files: &[PathBuf]) -> Option<std::collections::HashSet<String>> {
    use syn::visit::Visit;
    #[derive(Default)]
    struct V {
        symbols: std::collections::HashSet<String>,
        has_macro_item: bool,
    }
    impl<'a> Visit<'a> for V {
        fn visit_item_fn(&mut self, f: &'a syn::ItemFn) {
            self.symbols.extend(attr_symbol(&f.attrs, &f.sig.ident));
            syn::visit::visit_item_fn(self, f);
        }
        fn visit_item_static(&mut self, s: &'a syn::ItemStatic) {
            self.symbols.extend(attr_symbol(&s.attrs, &s.ident));
            syn::visit::visit_item_static(self, s);
        }
        fn visit_item_macro(&mut self, m: &'a syn::ItemMacro) {
            // `macro_rules! name { .. }` (has an ident) defines a macro; a bare `name!(..);` item invokes one
            if m.ident.is_none() {
                self.has_macro_item = true;
            }
        }
        fn visit_impl_item_fn(&mut self, f: &'a syn::ImplItemFn) {
            // `#[no_mangle]` on an associated fn exports the symbol under the fn's own name
            self.symbols.extend(attr_symbol(&f.attrs, &f.sig.ident));
            syn::visit::visit_impl_item_fn(self, f);
        }
        fn visit_impl_item_macro(&mut self, _: &'a syn::ImplItemMacro) {
            self.has_macro_item = true;
        }
    }
    let mut v = V::default();
    for f in rust_files {
        let src = std::fs::read_to_string(f).ok()?;
        v.visit_file(&syn::parse_file(&src).ok()?);
    }
    if v.has_macro_item {
        return None;
    }
    Some(v.symbols)
}

fn fnv(h: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *h = (*h ^ *b as u64).wrapping_mul(0x100000001b3);
    }
}

fn cache_root() -> PathBuf {
    crate::cargo_cache::cache_root().join("host")
}

fn dylib_name(stem: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    }
}

/// Rust dependency lines for the bridge crate (same renderer as the compiled build's Cargo.toml).
fn rust_dependency_lines(project_root: &Path) -> Vec<String> {
    let Ok(cfg) = crate::config::WjConfig::load_from_file(&project_root.join("wj.toml")) else {
        return Vec::new();
    };
    let wj_deps: Vec<String> = crate::package::graph::resolve(project_root)
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n.kind == crate::package::graph::DepKind::Windjammer)
        .map(|n| n.name)
        .collect();
    let mut names: Vec<&String> = cfg.dependencies.keys().filter(|n| !wj_deps.contains(n)).collect();
    names.sort();
    names
        .into_iter()
        .map(|n| crate::cargo_toml::dependency_management::dep_spec_to_cargo_line_with_base(n, &cfg.dependencies[n], Some(project_root)))
        .collect()
}

/// Ensure the bridge library for `sigs` exists; returns its path. `log` receives progress lines.
pub fn ensure(project_root: &Path, rust_files: &[PathBuf], sigs: &[ExternSig], log: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    let shims = shim_source(sigs);
    let deps = rust_dependency_lines(project_root);
    let uses_runtime = rust_files.iter().any(|f| std::fs::read_to_string(f).is_ok_and(|s| s.contains("windjammer_runtime")));
    let mut h: u64 = 0xcbf29ce484222325;
    fnv(&mut h, env!("CARGO_PKG_VERSION").as_bytes());
    fnv(&mut h, shims.as_bytes());
    for d in &deps {
        fnv(&mut h, d.as_bytes());
    }
    for f in rust_files {
        fnv(&mut h, f.to_string_lossy().as_bytes());
        fnv(&mut h, &std::fs::read(f).unwrap_or_default());
    }
    let stem = format!("wj_host_{:016x}", h);
    let dir = cache_root().join(&stem);
    let lib = dir.join("target").join("release").join(dylib_name(&stem));
    if lib.is_file() {
        return Ok(lib);
    }
    log(&format!("wj: building the host bridge for {} extern fn(s) (once; cached in {})", sigs.len(), dir.display()));
    std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    let mut manifest = format!(
        "[package]\nname = \"{stem}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[workspace]\n\n[lib]\ncrate-type = [\"cdylib\"]\npath = \"src/lib.rs\"\n\n[dependencies]\n"
    );
    for d in &deps {
        manifest.push_str(d);
        manifest.push('\n');
    }
    if uses_runtime && !deps.iter().any(|d| d.starts_with("windjammer-runtime")) {
        let rt = crate::cargo_toml::dependency_management::find_windjammer_runtime_path_with(None);
        let srcs: Vec<String> = rust_files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
        let map = crate::cargo_toml::runtime_features::FeatureMap::load(&rt);
        let feats = crate::cargo_toml::runtime_features::runtime_features(map.as_ref(), srcs.iter().map(|s| s.as_str()));
        let feats = feats.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(", ");
        manifest.push_str(&format!("windjammer-runtime = {{ path = \"{}\", default-features = false, features = [{feats}] }}\n", rt.display()));
    }
    let mut lib_rs = String::from("#![allow(dead_code, unused_imports, non_snake_case, clippy::all)]\n");
    for f in rust_files {
        let m = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        lib_rs.push_str(&format!("#[path = {:?}]\npub mod {};\n", f.display().to_string(), m));
    }
    lib_rs.push_str("mod wj_host_shims;\n");
    std::fs::write(dir.join("Cargo.toml"), manifest).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("src/lib.rs"), lib_rs).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("src/wj_host_shims.rs"), shims).map_err(|e| e.to_string())?;
    let out = Command::new("cargo")
        .args(["build", "--release", "--lib", "--quiet"])
        .current_dir(&dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if !out.status.success() || !lib.is_file() {
        return Err(format!("host bridge build failed:\n{}", String::from_utf8_lossy(&out.stderr)));
    }
    // one stable line per cold build: the interpreted-share metric counts these runs as "interpreted + native bridge"
    log(&format!(
        "wj: native bridge built for: {}",
        sigs.iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    Ok(lib)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(src: &str) -> Option<Vec<String>> {
        let dir = tempfile::TempDir::new().unwrap();
        let p = dir.path().join("a.rs");
        std::fs::write(&p, src).unwrap();
        exported_symbols_in(&[p]).map(|s| {
            let mut v: Vec<String> = s.into_iter().collect();
            v.sort();
            v
        })
    }

    #[test]
    fn finds_no_mangle_fns_at_any_depth_and_in_impl_methods() {
        let src = "// fn commented()\n#[no_mangle] pub extern \"C\" fn abs <T>(x: T) {}\nmod m { #[unsafe(no_mangle)] pub extern \"C\" fn inner() {} }\nstruct S; impl S { #[no_mangle] fn method() {} }\n";
        assert_eq!(
            names(src),
            Some(vec![
                "abs".to_string(),
                "inner".to_string(),
                "method".to_string()
            ])
        );
    }

    #[test]
    fn no_mangle_on_an_impl_method_is_the_symbol() {
        let src = "struct S;\nimpl S {\n    #[no_mangle]\n    pub extern \"C\" fn abs(x: i32) -> i32 { x }\n    #[unsafe(export_name = \"labs\")]\n    pub extern \"C\" fn other(x: i64) -> i64 { x }\n    pub fn plain() {}\n}\n";
        assert_eq!(
            names(src),
            Some(vec!["abs".to_string(), "labs".to_string()])
        );
        assert_eq!(names("struct S;\nimpl S { make_methods!(abs); }\n"), None);
    }

    #[test]
    fn cfg_attr_applied_symbol_attributes_count() {
        let src = "#[cfg_attr(feature = \"x\", no_mangle)]\npub extern \"C\" fn abs(x: i32) -> i32 { x }\n#[cfg_attr(all(), unsafe(no_mangle))]\npub extern \"C\" fn labs(x: i64) -> i64 { x }\n#[cfg_attr(unix, export_name = \"atoi\", inline)]\npub extern \"C\" fn my_atoi() {}\n#[cfg_attr(unix, inline)]\npub fn plain() {}\n";
        assert_eq!(
            names(src),
            Some(vec![
                "abs".to_string(),
                "atoi".to_string(),
                "labs".to_string()
            ])
        );
    }

    #[test]
    fn export_name_is_the_symbol_not_the_rust_name() {
        let src = "#[export_name = \"abs\"] pub extern \"C\" fn my_abs(x: i32) -> i32 { x }\n#[unsafe(export_name = \"labs\")] pub extern \"C\" fn my_labs(x: i64) -> i64 { x }\n";
        assert_eq!(
            names(src),
            Some(vec!["abs".to_string(), "labs".to_string()])
        );
    }

    #[test]
    fn plain_fn_is_not_an_exported_symbol() {
        assert_eq!(
            names(
                "pub fn abs(x: i32) -> i32 { x }\npub extern \"C\" fn labs(x: i64) -> i64 { x }\n"
            ),
            Some(vec![])
        );
    }

    #[test]
    fn macro_item_invocation_is_unknown_but_macro_definition_is_not() {
        assert_eq!(names("make_exports!(abs, labs);\n"), None);
        assert_eq!(names("mod m { make_exports! { abs } }\n"), None);
        assert_eq!(
            names("macro_rules! m { () => {} }\n#[no_mangle] pub extern \"C\" fn f() {}\n"),
            Some(vec!["f".to_string()])
        );
    }

    #[test]
    fn unparseable_file_is_unknown() {
        assert_eq!(names("fn ("), None);
    }

    #[test]
    fn rust_dependencies_make_the_symbols_unknown() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("a.rs"),
            "#[no_mangle] pub extern \"C\" fn f() {}\n",
        )
        .unwrap();
        let files = [dir.path().join("a.rs")];
        std::fs::write(
            dir.path().join("wj.toml"),
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        assert_eq!(
            exported_symbols(dir.path(), &files).map(|s| s.len()),
            Some(1)
        );
        std::fs::write(
            dir.path().join("wj.toml"),
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n[dependencies]\nitoa = \"1\"\n",
        )
        .unwrap();
        assert_eq!(exported_symbols(dir.path(), &files), None);
    }
}
