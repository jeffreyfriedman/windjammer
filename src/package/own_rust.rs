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

/// A `mod X;` item of a Cargo library root that is a Rust file.
#[derive(Clone, Debug)]
pub(crate) struct RustMod {
    pub name: String,
    pub file: PathBuf,
    /// Its `#[cfg(..)]` attributes as written, `#[cfg(feature = "web")]`: the compiled build gates the module by them,
    /// so a mount of it must be gated the same way.
    pub cfg: Vec<String>,
}

fn parse_rs(file: &Path) -> Option<syn::File> {
    syn::parse_file(&std::fs::read_to_string(file).ok()?).ok()
}

/// The `#[cfg(..)]` attributes of an item, as attribute lines.
fn cfg_lines(attrs: &[syn::Attribute]) -> Vec<String> {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("cfg"))
        .filter_map(|a| match &a.meta {
            syn::Meta::List(l) => Some(format!("#[cfg({})]", l.tokens)),
            _ => None,
        })
        .collect()
}

/// The file a `#[path = ".."]` attribute names, relative to `base`.
fn path_attr(attrs: &[syn::Attribute], base: &Path) -> Option<PathBuf> {
    attrs.iter().find_map(|a| match &a.meta {
        syn::Meta::NameValue(nv) if nv.path.is_ident("path") => match &nv.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) => Some(base.join(s.value())),
            _ => None,
        },
        _ => None,
    })
}

/// Is the item compiled only for tests (`#[cfg(test)]`, `#[cfg(all(test, ..))]`)? Nothing the host builds reaches it.
fn is_test_only(attrs: &[syn::Attribute]) -> bool {
    use syn::punctuated::Punctuated;
    fn test_only(m: &syn::Meta) -> bool {
        let members = |l: &syn::MetaList| {
            l.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
                .ok()
        };
        match m {
            syn::Meta::Path(p) => p.is_ident("test"),
            syn::Meta::List(l) if l.path.is_ident("all") => {
                members(l).is_some_and(|v| v.iter().any(test_only))
            }
            syn::Meta::List(l) if l.path.is_ident("any") => {
                members(l).is_some_and(|v| !v.is_empty() && v.iter().all(test_only))
            }
            _ => false,
        }
    }
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && a.parse_args::<syn::Meta>().is_ok_and(|m| test_only(&m))
    })
}

/// Does the predicate of a `#[cfg(..)]` hold for the host build: the package's default features, and the target values
/// of this binary (the host runs on the machine that runs `wj`)? A predicate it cannot decide counts as true, so the
/// mount stays and rustc decides.
fn cfg_on(m: &syn::Meta, features: &BTreeSet<String>) -> bool {
    use syn::punctuated::Punctuated;
    let members = |l: &syn::MetaList| {
        l.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            .ok()
    };
    match m {
        syn::Meta::Path(p) if p.is_ident("unix") => cfg!(unix),
        syn::Meta::Path(p) if p.is_ident("windows") => cfg!(windows),
        syn::Meta::Path(p) if p.is_ident("test") => false,
        syn::Meta::Path(p) if p.is_ident("debug_assertions") => cfg!(debug_assertions),
        syn::Meta::NameValue(nv) => {
            let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(v),
                ..
            }) = &nv.value
            else {
                return true;
            };
            let v = v.value();
            let Some(key) = nv.path.get_ident().map(|i| i.to_string()) else {
                return true;
            };
            match key.as_str() {
                "feature" => features.contains(&v),
                "target_os" => v == std::env::consts::OS,
                "target_family" => v == std::env::consts::FAMILY,
                "target_arch" => v == std::env::consts::ARCH,
                "target_pointer_width" => v == usize::BITS.to_string(),
                "target_endian" => {
                    v == if cfg!(target_endian = "little") {
                        "little"
                    } else {
                        "big"
                    }
                }
                _ => true,
            }
        }
        syn::Meta::List(l) if l.path.is_ident("all") => {
            members(l).is_none_or(|v| v.iter().all(|m| cfg_on(m, features)))
        }
        syn::Meta::List(l) if l.path.is_ident("any") => {
            members(l).is_none_or(|v| v.iter().any(|m| cfg_on(m, features)))
        }
        syn::Meta::List(l) if l.path.is_ident("not") => members(l)
            .and_then(|v| v.first().map(|m| !cfg_on(m, features)))
            .unwrap_or(true),
        _ => true,
    }
}

/// Do all the `#[cfg(..)]` lines (as `cfg_lines` writes them) hold for the host build?
pub(crate) fn cfg_active(lines: &[String], features: &BTreeSet<String>) -> bool {
    lines.iter().all(|l| {
        l.strip_prefix("#[cfg(")
            .and_then(|r| r.strip_suffix(")]"))
            .and_then(|t| syn::parse_str::<syn::Meta>(t).ok())
            .is_none_or(|m| cfg_on(&m, features))
    })
}

/// `mod X;` items of a Cargo library root that are Rust files, with their `cfg` gates.
pub(crate) fn rust_mods(lib: &Path) -> Vec<RustMod> {
    let Some(file) = parse_rs(lib) else {
        return Vec::new();
    };
    let base = lib.parent().unwrap_or(Path::new("."));
    let mut out = Vec::new();
    for item in &file.items {
        let syn::Item::Mod(m) = item else { continue };
        if m.content.is_some() {
            continue;
        }
        let name = m.ident.to_string();
        let attr_path = path_attr(&m.attrs, base);
        let file = attr_path.or_else(|| [base.join(format!("{name}.rs")), base.join(&name).join("mod.rs")].into_iter().find(|p| p.is_file()));
        if let Some(f) = file.filter(|f| f.is_file()) {
            out.push(RustMod {
                name,
                file: f,
                cfg: cfg_lines(&m.attrs),
            });
        }
    }
    out
}

/// `mod X;` items of a Cargo library root that are Rust files: `(X, file)`.
pub(crate) fn rust_modules(lib: &Path) -> Vec<(String, PathBuf)> {
    rust_mods(lib)
        .into_iter()
        .map(|m| (m.name, m.file))
        .collect()
}

/// A `pub use` (or `use`) of the library root that binds a name at the crate root: `pub use error::Error;`.
#[derive(Clone, Debug)]
pub(crate) struct RootUse {
    /// The name it binds (the rename, if any); `*` for a glob.
    pub name: String,
    /// The path from the crate root, without a leading `crate`/`self`: `["error", "Error"]`.
    pub path: Vec<String>,
    pub glob: bool,
    pub cfg: Vec<String>,
}

/// The `use` items of the library root (not test-only ones), one per bound name.
pub(crate) fn root_uses(lib: &Path) -> Vec<RootUse> {
    fn flatten(t: &syn::UseTree, prefix: &mut Vec<String>, cfg: &[String], out: &mut Vec<RootUse>) {
        match t {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                flatten(&p.tree, prefix, cfg, out);
                prefix.pop();
            }
            syn::UseTree::Name(n) if n.ident != "self" => {
                let mut path = prefix.clone();
                path.push(n.ident.to_string());
                out.push(RootUse {
                    name: n.ident.to_string(),
                    path,
                    glob: false,
                    cfg: cfg.to_vec(),
                });
            }
            syn::UseTree::Rename(r) if r.ident != "self" => {
                let mut path = prefix.clone();
                path.push(r.ident.to_string());
                out.push(RootUse {
                    name: r.rename.to_string(),
                    path,
                    glob: false,
                    cfg: cfg.to_vec(),
                });
            }
            syn::UseTree::Glob(_) => out.push(RootUse {
                name: "*".into(),
                path: prefix.clone(),
                glob: true,
                cfg: cfg.to_vec(),
            }),
            syn::UseTree::Group(g) => g.items.iter().for_each(|i| flatten(i, prefix, cfg, out)),
            _ => {}
        }
    }
    let Some(file) = parse_rs(lib) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in &file.items {
        let syn::Item::Use(u) = item else { continue };
        if is_test_only(&u.attrs) || u.leading_colon.is_some() {
            continue;
        }
        let mut found = Vec::new();
        flatten(&u.tree, &mut Vec::new(), &cfg_lines(&u.attrs), &mut found);
        for mut r in found {
            if matches!(r.path.first().map(String::as_str), Some("crate" | "self")) {
                r.path.remove(0);
            }
            if !r.path.is_empty() {
                out.push(r);
            }
        }
    }
    out
}

/// The files a mounted module file brings, `(file, module depth below the crate root)`, the file itself first (depth 1:
/// a module declared at the crate root): the `mod x;` it declares (not the stray files next to it), and theirs in turn,
/// by `#[path]` or the usual `x.rs` / `x/mod.rs`. Declarations under `#[cfg(test)]` are not followed. Also the notes
/// for a layout the host cannot build: mounted through `#[path]`, rustc looks for the children of `foo.rs` next to it,
/// not in `foo/`.
pub(crate) fn module_files(root: &Path) -> (Vec<(PathBuf, usize)>, Vec<String>) {
    struct Walk {
        files: Vec<(PathBuf, usize)>,
        notes: Vec<String>,
        seen: BTreeSet<PathBuf>,
    }
    /// `host`: where rustc looks for the children of `file` as the host mounts it; `real`: where the compiled build does.
    fn go(w: &mut Walk, file: &Path, depth: usize, host: PathBuf, real: PathBuf) {
        if !w.seen.insert(file.to_path_buf()) {
            return;
        }
        w.files.push((file.to_path_buf(), depth));
        let Some(parsed) = parse_rs(file) else { return };
        let base = file.parent().unwrap_or(Path::new(".")).to_path_buf();
        decls(w, file, &parsed.items, depth, &base, &host, &real);
    }
    fn decls(
        w: &mut Walk,
        file: &Path,
        items: &[syn::Item],
        depth: usize,
        base: &Path,
        host: &Path,
        real: &Path,
    ) {
        for item in items {
            let syn::Item::Mod(m) = item else { continue };
            if is_test_only(&m.attrs) {
                continue;
            }
            let name = m.ident.to_string();
            if let Some((_, inner)) = &m.content {
                let (h, r) = (host.join(&name), real.join(&name));
                let b = path_attr(&m.attrs, base).unwrap_or_else(|| base.join(&name));
                decls(w, file, inner, depth + 1, &b, &h, &r);
                continue;
            }
            if let Some(f) = path_attr(&m.attrs, base) {
                let dir = f.parent().unwrap_or(Path::new(".")).to_path_buf();
                if f.is_file() {
                    go(w, &f, depth + 1, dir.clone(), dir);
                }
                continue;
            }
            let find = |dir: &Path| {
                [
                    dir.join(format!("{name}.rs")),
                    dir.join(&name).join("mod.rs"),
                ]
                .into_iter()
                .find(|p| p.is_file())
            };
            if let Some(f) = find(host) {
                let child = host.join(&name);
                go(w, &f, depth + 1, child.clone(), child);
            } else if let Some(f) = find(real) {
                w.notes.push(format!("`{}` declares `mod {name};` and the compiled build finds `{}`, but the host mounts it through `#[path]`, where rustc looks next to the file, so the host build fails; put the module in `{}/mod.rs` or write `#[path = \"..\"]` on the declaration", file.display(), f.display(), file.with_extension("").display()));
                let child = real.join(&name);
                go(w, &f, depth + 1, child.clone(), child);
            }
        }
    }
    let mut w = Walk {
        files: Vec::new(),
        notes: Vec::new(),
        seen: BTreeSet::new(),
    };
    let parent = root.parent().unwrap_or(Path::new(".")).to_path_buf();
    let stem = root
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let real = if root.file_name().is_some_and(|n| n == "mod.rs") {
        parent.clone()
    } else {
        parent.join(stem)
    };
    go(&mut w, root, 1, parent, real);
    (w.files, w.notes)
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

/// The names at the crate root that a Rust file reaches through `crate::<name>` paths (`use crate::a::{B, C}`,
/// `use crate::{a, b::c}`, renames, `crate::a::f()` in expressions and types, and the tokens of macros), and through
/// `super::<name>` where `super` is the crate root: `depth` is the module depth of the file (1 for a module declared at
/// the crate root, so `super::x` there is `crate::x`). A name is a module or an item re-exported at the root. Decided
/// from the parsed items, so comments and string literals do not count, and so do not items compiled only for tests
/// (`#[cfg(test)]`). A file that does not parse names nothing.
pub(crate) fn crate_modules_used(file: &Path, depth: usize) -> BTreeSet<String> {
    use syn::visit::Visit;
    #[derive(Clone, Copy)]
    enum Base {
        Start,
        Crate,
        Supers(usize),
    }
    enum Step {
        Next(Base),
        Root(String),
        Dead,
    }
    struct Uses {
        names: BTreeSet<String>,
        depth: usize,
    }
    impl Uses {
        fn step(&self, b: Base, id: &str) -> Step {
            match b {
                Base::Start => match id {
                    "crate" => Step::Next(Base::Crate),
                    "super" => Step::Next(Base::Supers(1)),
                    _ => Step::Dead,
                },
                Base::Crate if id == "self" => Step::Dead,
                Base::Crate => Step::Root(id.to_string()),
                Base::Supers(k) if id == "super" => Step::Next(Base::Supers(k + 1)),
                Base::Supers(k) if k == self.depth && id != "self" => Step::Root(id.to_string()),
                Base::Supers(_) => Step::Dead,
            }
        }
        fn path<'a>(&mut self, idents: impl Iterator<Item = &'a str>) {
            let mut b = Base::Start;
            for id in idents {
                match self.step(b, id) {
                    Step::Next(nb) => b = nb,
                    Step::Root(name) => {
                        self.names.insert(name);
                        return;
                    }
                    Step::Dead => return,
                }
            }
        }
        fn tree(&mut self, t: &syn::UseTree, b: Base) {
            let leaf = |this: &mut Self, ident: &syn::Ident| {
                if let Step::Root(name) = this.step(b, &ident.to_string()) {
                    this.names.insert(name);
                }
            };
            match t {
                syn::UseTree::Path(p) => match self.step(b, &p.ident.to_string()) {
                    Step::Next(nb) => self.tree(&p.tree, nb),
                    Step::Root(name) => {
                        self.names.insert(name);
                    }
                    Step::Dead => {}
                },
                syn::UseTree::Name(n) => leaf(self, &n.ident),
                syn::UseTree::Rename(r) => leaf(self, &r.ident),
                syn::UseTree::Group(g) => g.items.iter().for_each(|i| self.tree(i, b)),
                // `use crate::*;` / `use super::*;` at the root: every name of the root, so no module in particular
                syn::UseTree::Glob(_) => {
                    if matches!(b, Base::Crate) || matches!(b, Base::Supers(k) if k == self.depth) {
                        self.names.insert("*".to_string());
                    }
                }
            }
        }
        /// The `crate::a` / `super::a` paths in the tokens of a macro.
        fn tokens(&mut self, ts: proc_macro2::TokenStream) {
            use proc_macro2::TokenTree;
            let toks: Vec<TokenTree> = ts.into_iter().collect();
            let colon = |t: &TokenTree| matches!(t, TokenTree::Punct(p) if p.as_char() == ':');
            let mut i = 0;
            while i < toks.len() {
                match &toks[i] {
                    TokenTree::Group(g) => self.tokens(g.stream()),
                    TokenTree::Ident(id) if id == "crate" || id == "super" => {
                        let mut ids = vec![id.to_string()];
                        let mut j = i + 1;
                        while j + 2 < toks.len() && colon(&toks[j]) && colon(&toks[j + 1]) {
                            let TokenTree::Ident(next) = &toks[j + 2] else {
                                break;
                            };
                            ids.push(next.to_string());
                            j += 3;
                        }
                        self.path(ids.iter().map(String::as_str));
                        i = j;
                        continue;
                    }
                    _ => {}
                }
                i += 1;
            }
        }
    }
    fn item_attrs(i: &syn::Item) -> &[syn::Attribute] {
        use syn::Item::*;
        match i {
            Const(x) => &x.attrs,
            Enum(x) => &x.attrs,
            ExternCrate(x) => &x.attrs,
            Fn(x) => &x.attrs,
            ForeignMod(x) => &x.attrs,
            Impl(x) => &x.attrs,
            Macro(x) => &x.attrs,
            Mod(x) => &x.attrs,
            Static(x) => &x.attrs,
            Struct(x) => &x.attrs,
            Trait(x) => &x.attrs,
            TraitAlias(x) => &x.attrs,
            Type(x) => &x.attrs,
            Union(x) => &x.attrs,
            Use(x) => &x.attrs,
            _ => &[],
        }
    }
    impl<'ast> Visit<'ast> for Uses {
        fn visit_item(&mut self, i: &'ast syn::Item) {
            if !is_test_only(item_attrs(i)) {
                syn::visit::visit_item(self, i);
            }
        }
        fn visit_impl_item(&mut self, i: &'ast syn::ImplItem) {
            let attrs: &[syn::Attribute] = match i {
                syn::ImplItem::Const(x) => &x.attrs,
                syn::ImplItem::Fn(x) => &x.attrs,
                syn::ImplItem::Type(x) => &x.attrs,
                syn::ImplItem::Macro(x) => &x.attrs,
                _ => &[][..],
            };
            if !is_test_only(attrs) {
                syn::visit::visit_impl_item(self, i);
            }
        }
        fn visit_trait_item(&mut self, i: &'ast syn::TraitItem) {
            let attrs: &[syn::Attribute] = match i {
                syn::TraitItem::Const(x) => &x.attrs,
                syn::TraitItem::Fn(x) => &x.attrs,
                syn::TraitItem::Type(x) => &x.attrs,
                syn::TraitItem::Macro(x) => &x.attrs,
                _ => &[][..],
            };
            if !is_test_only(attrs) {
                syn::visit::visit_trait_item(self, i);
            }
        }
        fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
            // inside an inline module `super` is that module
            let inline = m.content.is_some();
            self.depth += inline as usize;
            syn::visit::visit_item_mod(self, m);
            self.depth -= inline as usize;
        }
        fn visit_item_use(&mut self, i: &'ast syn::ItemUse) {
            self.tree(&i.tree, Base::Start);
        }
        fn visit_path(&mut self, p: &'ast syn::Path) {
            self.path(
                p.segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect::<Vec<_>>()
                    .iter()
                    .map(String::as_str),
            );
            syn::visit::visit_path(self, p);
        }
        fn visit_macro(&mut self, m: &'ast syn::Macro) {
            self.tokens(m.tokens.clone());
            syn::visit::visit_macro(self, m);
        }
    }
    let mut v = Uses {
        names: BTreeSet::new(),
        depth,
    };
    if let Some(parsed) = parse_rs(file) {
        v.visit_file(&parsed);
    }
    v.names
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
