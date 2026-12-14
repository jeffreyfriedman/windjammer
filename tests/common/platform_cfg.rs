//! Classifier for the platform-boundary gate (docs/design/platform-boundary.md), over `syn` ASTs.
//!
//! Shared code must not branch on the operating system inside a function body. This module finds every such
//! branch on real AST nodes (never on line text):
//!
//! - class (b): an OS `#[cfg(...)]` on anything that is not a whole item of a module, impl, trait or extern block:
//!   a statement, `let`, expression, match arm, struct field, enum variant, fn parameter, or an item declared INSIDE a
//!   fn body (a `use`, `const` or helper fn under an OS cfg);
//! - class (c): a `cfg!(...)` runtime branch whose predicate names an OS, also inside other macros' arguments.
//!
//! A predicate names an OS when any leaf of its `any`/`all`/`not` tree is `unix`, `windows`, `target_os`,
//! `target_family`, `target_vendor` or `target_env`. Whole items (class a: `#[cfg(unix)] fn f`) are the platform
//! interface and are not counted. Test-only code is skipped by its own `#[cfg(test)]` / `#[test]` attribute, so a
//! `#[cfg(test)]` on one item hides that item and nothing after it.
//!
//! Each site is identified by `kind|file|enclosing fn path|node|predicate` (no line numbers), so a baseline of sites
//! catches a swap (one site removed, another added) that a count would not.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use syn::visit::{self, Visit};

/// The only files and directories that may branch on the OS in a shared way: the platform modules. A new
/// `platform.rs` anywhere else is NOT exempt; it has to be added here on purpose.
pub const PLATFORM_MODULES: [&str; 5] = [
    "src/platform.rs",
    "crates/windjammer-lsp/src/platform.rs",
    "crates/windjammer-runtime/src/platform/",
    "crates/windjammer-runtime/src/platform_core/",
    // the unix-only file-descriptor layer of the capability runtime (its parent declares it `#[cfg(unix)] mod`)
    "crates/windjammer-runtime/src/caps_core/fdio.rs",
];

/// Predicate keys that name an operating system.
const OS_KEYS: [&str; 6] = ["unix", "windows", "target_os", "target_family", "target_vendor", "target_env"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    pub kind: char,
    pub file: String,
    pub func: String,
    pub node: String,
    pub pred: String,
    pub line: usize,
}

impl Site {
    /// The baseline identity: everything except the line number.
    pub fn key(&self) -> String {
        format!("{}|{}|{}|{}|{}", self.kind, self.file, self.func, self.node, self.pred)
    }
}

// ---------------------------------------------------------------------------------------------
// cfg predicates
// ---------------------------------------------------------------------------------------------

enum Pred {
    Leaf(String),
    Any(Vec<Pred>),
    All(Vec<Pred>),
    Not(Vec<Pred>),
}

fn parse_pred(tokens: proc_macro2::TokenStream) -> Option<Vec<Pred>> {
    use syn::parse::Parser;
    let list = syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated.parse2(tokens).ok()?;
    list.iter().map(pred_of_meta).collect()
}

fn pred_of_meta(m: &syn::Meta) -> Option<Pred> {
    match m {
        syn::Meta::Path(p) => Some(Pred::Leaf(p.get_ident()?.to_string())),
        syn::Meta::NameValue(nv) => Some(Pred::Leaf(nv.path.get_ident()?.to_string())),
        syn::Meta::List(l) => {
            let kids = parse_pred(l.tokens.clone())?;
            match l.path.get_ident()?.to_string().as_str() {
                "any" => Some(Pred::Any(kids)),
                "all" => Some(Pred::All(kids)),
                "not" => Some(Pred::Not(kids)),
                _ => None,
            }
        }
    }
}

fn mentions_os(p: &Pred) -> bool {
    match p {
        Pred::Leaf(k) => OS_KEYS.contains(&k.as_str()),
        Pred::Any(v) | Pred::All(v) | Pred::Not(v) => v.iter().any(mentions_os),
    }
}

/// True when the predicate can hold only in a test build.
fn requires_test(p: &Pred) -> bool {
    match p {
        Pred::Leaf(k) => k == "test",
        Pred::All(v) => v.iter().any(requires_test),
        Pred::Any(v) => !v.is_empty() && v.iter().all(requires_test),
        Pred::Not(_) => false,
    }
}

/// How a cfg predicate (the tokens inside `cfg(...)`) reads.
struct Reading {
    names_os: bool,
    test_only: bool,
}

fn read_pred(tokens: &proc_macro2::TokenStream) -> Reading {
    match parse_pred(tokens.clone()) {
        Some(ps) => Reading { names_os: ps.iter().any(mentions_os), test_only: ps.iter().any(requires_test) },
        // Unparseable: read the words, so an odd spelling still counts rather than slipping through.
        None => {
            let text = tokens.to_string();
            Reading {
                names_os: OS_KEYS.iter().any(|k| text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == *k)),
                test_only: false,
            }
        }
    }
}

fn norm(tokens: &proc_macro2::TokenStream) -> String {
    tokens.to_string().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cfg_tokens(a: &syn::Attribute) -> Option<proc_macro2::TokenStream> {
    if !a.path().is_ident("cfg") {
        return None;
    }
    match &a.meta {
        syn::Meta::List(l) => Some(l.tokens.clone()),
        _ => None,
    }
}

/// `#[cfg(test)]`-style or `#[test]`-style: the item exists only in a test build.
fn is_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        let last = a.path().segments.last().map(|s| s.ident.to_string());
        if matches!(last.as_deref(), Some("test") | Some("bench")) && !a.path().is_ident("cfg") {
            return true;
        }
        cfg_tokens(a).is_some_and(|t| read_pred(&t).test_only)
    })
}

// ---------------------------------------------------------------------------------------------
// attribute accessors (whole items)
// ---------------------------------------------------------------------------------------------

fn item_attrs(i: &syn::Item) -> &[syn::Attribute] {
    use syn::Item as I;
    match i {
        I::Const(x) => &x.attrs,
        I::Enum(x) => &x.attrs,
        I::ExternCrate(x) => &x.attrs,
        I::Fn(x) => &x.attrs,
        I::ForeignMod(x) => &x.attrs,
        I::Impl(x) => &x.attrs,
        I::Macro(x) => &x.attrs,
        I::Mod(x) => &x.attrs,
        I::Static(x) => &x.attrs,
        I::Struct(x) => &x.attrs,
        I::Trait(x) => &x.attrs,
        I::TraitAlias(x) => &x.attrs,
        I::Type(x) => &x.attrs,
        I::Union(x) => &x.attrs,
        I::Use(x) => &x.attrs,
        _ => &[],
    }
}

fn impl_item_attrs(i: &syn::ImplItem) -> &[syn::Attribute] {
    match i {
        syn::ImplItem::Const(x) => &x.attrs,
        syn::ImplItem::Fn(x) => &x.attrs,
        syn::ImplItem::Type(x) => &x.attrs,
        syn::ImplItem::Macro(x) => &x.attrs,
        _ => &[],
    }
}

fn trait_item_attrs(i: &syn::TraitItem) -> &[syn::Attribute] {
    match i {
        syn::TraitItem::Const(x) => &x.attrs,
        syn::TraitItem::Fn(x) => &x.attrs,
        syn::TraitItem::Type(x) => &x.attrs,
        syn::TraitItem::Macro(x) => &x.attrs,
        _ => &[],
    }
}

fn foreign_item_attrs(i: &syn::ForeignItem) -> &[syn::Attribute] {
    match i {
        syn::ForeignItem::Fn(x) => &x.attrs,
        syn::ForeignItem::Static(x) => &x.attrs,
        syn::ForeignItem::Type(x) => &x.attrs,
        syn::ForeignItem::Macro(x) => &x.attrs,
        _ => &[],
    }
}

fn type_name(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default(),
        syn::Type::Reference(r) => type_name(&r.elem),
        _ => "_".to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// out-of-line module declarations (to find the files a `#[cfg(test)] mod x;` hides)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ModDecl {
    /// Names of the inline modules this declaration sits in.
    pub inline: Vec<String>,
    pub name: String,
    pub path_attr: Option<String>,
    pub test_only: bool,
}

// ---------------------------------------------------------------------------------------------
// the visitor
// ---------------------------------------------------------------------------------------------

struct Scan<'f> {
    file: &'f str,
    stack: Vec<String>,
    inline_mods: Vec<String>,
    fn_depth: usize,
    /// Attributes of the item being entered that `visit_attribute` must skip (they were classified as whole-item).
    skip_attrs: usize,
    node: &'static str,
    sites: Vec<Site>,
    mods: Vec<ModDecl>,
}

impl Scan<'_> {
    fn func(&self) -> String {
        if self.stack.is_empty() {
            "<module>".to_string()
        } else {
            self.stack.join("::")
        }
    }

    fn push(&mut self, kind: char, node: &str, pred: &proc_macro2::TokenStream, span: proc_macro2::Span) {
        self.sites.push(Site { kind, file: self.file.to_string(), func: self.func(), node: node.to_string(), pred: norm(pred), line: span.start().line });
    }

    /// Attributes of an item node. Inside a fn body an item is part of the shared body: class (b). Elsewhere it is a
    /// whole item (class a), which is the platform interface and is not counted.
    fn item_attrs(&mut self, attrs: &[syn::Attribute]) {
        use syn::spanned::Spanned;
        self.skip_attrs = attrs.len();
        if self.fn_depth == 0 {
            return;
        }
        for a in attrs {
            if let Some(t) = cfg_tokens(a) {
                let r = read_pred(&t);
                if r.names_os && !r.test_only {
                    self.push('b', "item-in-fn", &t, a.span());
                }
            }
        }
    }

    fn with_name<T>(&mut self, name: String, f: impl FnOnce(&mut Self) -> T) -> T {
        self.stack.push(name);
        let out = f(self);
        self.stack.pop();
        out
    }

    fn with_node<T>(&mut self, node: &'static str, f: impl FnOnce(&mut Self) -> T) -> T {
        let prev = std::mem::replace(&mut self.node, node);
        let out = f(self);
        self.node = prev;
        out
    }

    fn in_fn<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.fn_depth += 1;
        let out = f(self);
        self.fn_depth -= 1;
        out
    }

    fn record_mod(&mut self, m: &syn::ItemMod) {
        if m.content.is_some() {
            return;
        }
        let path_attr = m.attrs.iter().find_map(|a| {
            if !a.path().is_ident("path") {
                return None;
            }
            match &a.meta {
                syn::Meta::NameValue(nv) => match &nv.value {
                    syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => Some(s.value()),
                    _ => None,
                },
                _ => None,
            }
        });
        self.mods.push(ModDecl { inline: self.inline_mods.clone(), name: m.ident.to_string(), path_attr, test_only: is_test_only(&m.attrs) });
    }

    /// `cfg!(...)` anywhere in a macro's tokens (and `#[cfg(...)]` written inside a macro body).
    fn scan_tokens(&mut self, ts: proc_macro2::TokenStream) {
        let tts: Vec<proc_macro2::TokenTree> = ts.into_iter().collect();
        for (i, t) in tts.iter().enumerate() {
            match t {
                proc_macro2::TokenTree::Ident(id) if *id == "cfg" => {
                    let bang = matches!(tts.get(i + 1), Some(proc_macro2::TokenTree::Punct(p)) if p.as_char() == '!');
                    if let (true, Some(proc_macro2::TokenTree::Group(g))) = (bang, tts.get(i + 2)) {
                        let r = read_pred(&g.stream());
                        if r.names_os && !r.test_only {
                            self.push('c', "cfg!", &g.stream(), id.span());
                        }
                    }
                }
                proc_macro2::TokenTree::Punct(p) if p.as_char() == '#' => {
                    if let Some(proc_macro2::TokenTree::Group(g)) = tts.get(i + 1) {
                        if g.delimiter() == proc_macro2::Delimiter::Bracket {
                            let inner: Vec<proc_macro2::TokenTree> = g.stream().into_iter().collect();
                            if let (Some(proc_macro2::TokenTree::Ident(id)), Some(proc_macro2::TokenTree::Group(args))) = (inner.first(), inner.get(1)) {
                                if *id == "cfg" {
                                    let r = read_pred(&args.stream());
                                    if r.names_os && !r.test_only {
                                        self.push('b', "macro-body", &args.stream(), p.span());
                                    }
                                }
                            }
                        }
                    }
                }
                proc_macro2::TokenTree::Group(g) => self.scan_tokens(g.stream()),
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_attribute(&mut self, a: &'ast syn::Attribute) {
        if self.skip_attrs > 0 {
            self.skip_attrs -= 1;
            return;
        }
        if let Some(t) = cfg_tokens(a) {
            let r = read_pred(&t);
            if r.names_os && !r.test_only {
                use syn::spanned::Spanned;
                let node = self.node;
                self.push('b', node, &t, a.span());
            }
        }
    }

    fn visit_file(&mut self, f: &'ast syn::File) {
        // `#![cfg(unix)]` at the top of a file is a whole-module cfg
        self.skip_attrs = f.attrs.len();
        visit::visit_file(self, f);
    }

    fn visit_item(&mut self, i: &'ast syn::Item) {
        let attrs = item_attrs(i);
        if let syn::Item::Mod(m) = i {
            self.record_mod(m);
        }
        if is_test_only(attrs) {
            return;
        }
        self.item_attrs(attrs);
        visit::visit_item(self, i);
    }

    fn visit_impl_item(&mut self, i: &'ast syn::ImplItem) {
        let attrs = impl_item_attrs(i);
        if is_test_only(attrs) {
            return;
        }
        self.item_attrs(attrs);
        visit::visit_impl_item(self, i);
    }

    fn visit_trait_item(&mut self, i: &'ast syn::TraitItem) {
        let attrs = trait_item_attrs(i);
        if is_test_only(attrs) {
            return;
        }
        self.item_attrs(attrs);
        visit::visit_trait_item(self, i);
    }

    fn visit_foreign_item(&mut self, i: &'ast syn::ForeignItem) {
        let attrs = foreign_item_attrs(i);
        if is_test_only(attrs) {
            return;
        }
        self.item_attrs(attrs);
        visit::visit_foreign_item(self, i);
    }

    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        self.inline_mods.push(m.ident.to_string());
        self.with_name(m.ident.to_string(), |s| visit::visit_item_mod(s, m));
        self.inline_mods.pop();
    }

    fn visit_item_impl(&mut self, m: &'ast syn::ItemImpl) {
        let name = format!("impl {}", type_name(&m.self_ty));
        self.with_name(name, |s| visit::visit_item_impl(s, m));
    }

    fn visit_item_trait(&mut self, m: &'ast syn::ItemTrait) {
        self.with_name(m.ident.to_string(), |s| visit::visit_item_trait(s, m));
    }

    fn visit_item_fn(&mut self, m: &'ast syn::ItemFn) {
        self.with_name(m.sig.ident.to_string(), |s| s.in_fn(|s| visit::visit_item_fn(s, m)));
    }

    fn visit_impl_item_fn(&mut self, m: &'ast syn::ImplItemFn) {
        self.with_name(m.sig.ident.to_string(), |s| s.in_fn(|s| visit::visit_impl_item_fn(s, m)));
    }

    fn visit_trait_item_fn(&mut self, m: &'ast syn::TraitItemFn) {
        self.with_name(m.sig.ident.to_string(), |s| s.in_fn(|s| visit::visit_trait_item_fn(s, m)));
    }

    fn visit_item_const(&mut self, m: &'ast syn::ItemConst) {
        self.with_name(m.ident.to_string(), |s| visit::visit_item_const(s, m));
    }

    fn visit_item_static(&mut self, m: &'ast syn::ItemStatic) {
        self.with_name(m.ident.to_string(), |s| visit::visit_item_static(s, m));
    }

    fn visit_impl_item_const(&mut self, m: &'ast syn::ImplItemConst) {
        self.with_name(m.ident.to_string(), |s| visit::visit_impl_item_const(s, m));
    }

    fn visit_local(&mut self, i: &'ast syn::Local) {
        self.with_node("let", |s| visit::visit_local(s, i));
    }

    fn visit_stmt_macro(&mut self, i: &'ast syn::StmtMacro) {
        self.with_node("stmt-macro", |s| visit::visit_stmt_macro(s, i));
    }

    fn visit_expr(&mut self, i: &'ast syn::Expr) {
        self.with_node("expr", |s| visit::visit_expr(s, i));
    }

    fn visit_arm(&mut self, i: &'ast syn::Arm) {
        self.with_node("arm", |s| visit::visit_arm(s, i));
    }

    fn visit_field(&mut self, i: &'ast syn::Field) {
        self.with_node("field", |s| visit::visit_field(s, i));
    }

    fn visit_field_value(&mut self, i: &'ast syn::FieldValue) {
        self.with_node("field-value", |s| visit::visit_field_value(s, i));
    }

    fn visit_field_pat(&mut self, i: &'ast syn::FieldPat) {
        self.with_node("field-pat", |s| visit::visit_field_pat(s, i));
    }

    fn visit_variant(&mut self, i: &'ast syn::Variant) {
        self.with_node("variant", |s| visit::visit_variant(s, i));
    }

    fn visit_fn_arg(&mut self, i: &'ast syn::FnArg) {
        self.with_node("param", |s| visit::visit_fn_arg(s, i));
    }

    fn visit_generic_param(&mut self, i: &'ast syn::GenericParam) {
        self.with_node("generic", |s| visit::visit_generic_param(s, i));
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        let last = m.path.segments.last().map(|s| s.ident.to_string());
        if last.as_deref() == Some("cfg") {
            let r = read_pred(&m.tokens);
            if r.names_os && !r.test_only {
                use syn::spanned::Spanned;
                self.push('c', "cfg!", &m.tokens, m.span());
            }
        } else {
            self.scan_tokens(m.tokens.clone());
        }
        visit::visit_macro(self, m);
    }
}

/// The result of scanning one source text.
pub struct FileScan {
    pub sites: Vec<Site>,
    pub mods: Vec<ModDecl>,
}

/// Scan one file's text. `file` is the repository-relative path (forward slashes). `Err` when the text does not parse.
pub fn scan_source(file: &str, text: &str) -> Result<FileScan, String> {
    let ast = syn::parse_file(text).map_err(|e| format!("{file}: {e}"))?;
    let mut s = Scan { file, stack: Vec::new(), inline_mods: Vec::new(), fn_depth: 0, skip_attrs: 0, node: "expr", sites: Vec::new(), mods: Vec::new() };
    s.visit_file(&ast);
    Ok(FileScan { sites: s.sites, mods: s.mods })
}

// ---------------------------------------------------------------------------------------------
// the tree
// ---------------------------------------------------------------------------------------------

pub fn is_platform_module(rel: &str) -> bool {
    PLATFORM_MODULES.iter().any(|p| if p.ends_with('/') { rel.starts_with(p) } else { rel == *p })
}

/// Cargo's own non-product trees: integration tests, benches and examples. (Test modules inside `src/` are excluded
/// by their `#[cfg(test)]`, not by their file name.)
fn is_non_product_path(rel: &str) -> bool {
    rel.split('/').any(|c| matches!(c, "tests" | "benches" | "examples" | "target" | "node_modules"))
}

fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
        if p.is_dir() {
            if !is_non_product_path(&format!("{rel}/")) && !rel.rsplit('/').next().is_some_and(|n| n.starts_with('.')) {
                walk(&p, root, out);
            }
        } else if rel.ends_with(".rs") && !is_non_product_path(&rel) {
            out.push(rel);
        }
    }
}

/// Files that a test-only `mod x;` declaration pulls in (and everything those declare in turn).
fn test_only_files(decls: &[(String, Vec<ModDecl>)], all: &BTreeSet<String>) -> BTreeSet<String> {
    let mut hidden: BTreeSet<String> = BTreeSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for (file, mods) in decls {
            let parent_hidden = hidden.contains(file);
            for m in mods {
                if !(m.test_only || parent_hidden) {
                    continue;
                }
                for cand in module_files(file, m) {
                    if all.contains(&cand) && hidden.insert(cand) {
                        changed = true;
                    }
                }
            }
        }
    }
    hidden
}

/// The files `mod name;` (declared in `file`) can refer to.
fn module_files(file: &str, m: &ModDecl) -> Vec<String> {
    let (dir, stem) = match file.rsplit_once('/') {
        Some((d, f)) => (d.to_string(), f.trim_end_matches(".rs").to_string()),
        None => (String::new(), file.trim_end_matches(".rs").to_string()),
    };
    let join = |a: &str, b: &str| if a.is_empty() { b.to_string() } else { format!("{a}/{b}") };
    // mod.rs, lib.rs, main.rs and the crate roots under src/bin keep their children next to them; any other file
    // keeps them in a directory named after itself
    let crate_root = matches!(stem.as_str(), "mod" | "lib" | "main") || dir.ends_with("src/bin") || dir.ends_with("/bin");
    let mut base = if crate_root { dir.clone() } else { join(&dir, &stem) };
    for i in &m.inline {
        base = join(&base, i);
    }
    if let Some(p) = &m.path_attr {
        let rel_dir = if m.inline.is_empty() { dir.clone() } else { base.clone() };
        return vec![normalize(&join(&rel_dir, p))];
    }
    vec![join(&base, &format!("{}.rs", m.name)), join(&base, &format!("{}/mod.rs", m.name))]
}

fn normalize(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out.join("/")
}

/// Every class (b) and (c) site under `src/` and `crates/` of `root`: outside the platform modules and outside
/// test-only code. `Err` lists files that do not parse (a gate that cannot read a file must not pass it).
pub fn scan_tree(root: &Path) -> Result<Vec<Site>, Vec<String>> {
    let mut files = Vec::new();
    for top in ["src", "crates"] {
        walk(&root.join(top), root, &mut files);
    }
    let all: BTreeSet<String> = files.iter().cloned().collect();
    let mut scans: Vec<(String, FileScan)> = Vec::new();
    let mut errors = Vec::new();
    for f in &files {
        let text = match std::fs::read_to_string(root.join(f)) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("{f}: {e}"));
                continue;
            }
        };
        match scan_source(f, &text) {
            Ok(s) => scans.push((f.clone(), s)),
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let decls: Vec<(String, Vec<ModDecl>)> = scans.iter().map(|(f, s)| (f.clone(), s.mods.clone())).collect();
    let hidden = test_only_files(&decls, &all);
    let mut sites = Vec::new();
    for (f, s) in scans {
        if is_platform_module(&f) || hidden.contains(&f) {
            continue;
        }
        sites.extend(s.sites);
    }
    sites.sort();
    Ok(sites)
}

// ---------------------------------------------------------------------------------------------
// baseline and comparison
// ---------------------------------------------------------------------------------------------

pub const BASELINE_PATH: &str = "scripts/ci/platform-cfg-baseline.txt";

/// The keys of a baseline text (comments and blank lines skipped), sorted, duplicates kept (a multiset).
pub fn parse_baseline(text: &str) -> Vec<String> {
    let mut keys: Vec<String> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect();
    keys.sort();
    keys
}

pub fn render_baseline(keys: &[String]) -> String {
    let mut out = String::from(
        "# Sites where shared code branches on the OS inside a function body (docs/design/platform-boundary.md).\n\
         # One line per site: kind|file|enclosing fn|node|cfg predicate. b = OS #[cfg] on a statement/field/arm/..., c = cfg!() branch.\n\
         # Checked by tests/platform_cfg_gate_test.rs: a site may be REMOVED (run `scripts/update-platform-cfg-baseline.sh`) and never added,\n\
         # and the list may not be longer than the merge base's. Never edit this file to add a line.\n",
    );
    for k in keys {
        out.push_str(k);
        out.push('\n');
    }
    out
}

/// `a` minus `b` as multisets: the elements of `a` that `b` does not account for.
pub fn multiset_minus(a: &[String], b: &[String]) -> Vec<String> {
    let mut rest: Vec<String> = b.to_vec();
    let mut out = Vec::new();
    for k in a {
        if let Some(i) = rest.iter().position(|r| r == k) {
            rest.swap_remove(i);
        } else {
            out.push(k.clone());
        }
    }
    out
}

/// Everything wrong with `measured` against the committed `baseline` and the merge base's baseline (`None` when no
/// merge base is available or the file did not exist there). Empty means the gate is green.
pub fn problems(measured: &[Site], baseline: &[String], at_base: Option<&[String]>) -> Vec<String> {
    let mut sorted: Vec<&Site> = measured.iter().collect();
    sorted.sort();
    let keys: Vec<String> = sorted.iter().map(|s| s.key()).collect();
    let mut out = Vec::new();
    for k in multiset_minus(&keys, baseline) {
        let line = sorted.iter().find(|s| s.key() == k).map(|s| s.line).unwrap_or(0);
        out.push(format!("NEW OS branch in shared code (line {line}): {k}"));
    }
    for k in multiset_minus(baseline, &keys) {
        out.push(format!("STALE baseline line (the site is gone: remove it with scripts/update-platform-cfg-baseline.sh): {k}"));
    }
    if let Some(base) = at_base {
        for k in multiset_minus(baseline, base) {
            out.push(format!("baseline GREW against the merge base (a baseline may only shrink): {k}"));
        }
    }
    out
}

/// The baseline file of `root`. A missing or unreadable file is an error: the gate fails closed.
pub fn load_baseline(root: &Path) -> Result<Vec<String>, String> {
    std::fs::read_to_string(root.join(BASELINE_PATH)).map(|t| parse_baseline(&t)).map_err(|e| format!("{BASELINE_PATH}: {e}"))
}

/// The sites of one source text as `scan_tree` counts them (platform modules are exempt, by path).
pub fn counted_sites(file: &str, text: &str) -> Result<Vec<Site>, String> {
    if is_platform_module(file) {
        return Ok(Vec::new());
    }
    scan_source(file, text).map(|s| s.sites)
}
