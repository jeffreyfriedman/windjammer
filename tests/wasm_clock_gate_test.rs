#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! The browser playground (ADR-0034) runs this library compiled to wasm32-unknown-unknown, where
//! `Instant::now()` and `SystemTime::now()` panic ("time not implemented on this platform"). A clock read that
//! the interpreter or the checker reaches on that target breaks every playground run, and nothing but a wasm
//! build shows it. This gate makes each clock read in `src/` a decision: `tests/wasm_clock_sites.txt` lists, per
//! file, how many ungated reads it has (`FILE COUNT`), and the test fails when a file gains one, gains a first
//! one, or loses one without the list being lowered. One walk decides what
//! is gated. Each file is parsed with `syn`, and every cfg is read from the attributes of the item, statement or
//! expression that carries it (never from nearby lines, comments or strings) and evaluated with three-valued
//! logic: `target_arch = "wasm32"` is true, every other predicate is unknown, and `not`/`all`/`any` combine them
//! exactly. Code is gated off only when a predicate is definitely false; `cfg_attr` never gates. A read is not
//! counted when it sits inside gated-off code (including `if cfg!(..)` branches), and a read in a file that
//! belongs to a gated-off module is not counted either. The walk follows `mod x;` items from `src/lib.rs`,
//! `src/main.rs` and `src/bin/*.rs` to `x.rs`, `x/mod.rs` or `#[path]`, through inline modules (`mod a { mod b; }`
//! is `a/b.rs`), and a gated module gates every module declared below it. A positive `cfg(target_arch =
//! "wasm32")` gates nothing, and a file reached by both a gated and an ungated declaration stays counted.
//! Modules are resolved from declarations, never from file or directory names.
//!
//! A new read belongs behind a clock port (`interpreter::engine::Epoch`, the simulated world's clock), behind
//! that cfg, or in a module only the native CLI reaches; only then may the count in the list be raised. The
//! end-to-end check is `scripts/book/playground_check.wj` (the `Playground parity` step of book.yml).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Three-valued cfg: only `target_arch = "wasm32"` is known (true on the playground target); every other
/// predicate is unknown, so a module or read counts as gated off only when the predicate is definitely false.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tri {
    True,
    False,
    Unknown,
}

impl Tri {
    fn not(self) -> Tri {
        match self {
            Tri::True => Tri::False,
            Tri::False => Tri::True,
            Tri::Unknown => Tri::Unknown,
        }
    }
}

fn meta_list(l: &syn::MetaList) -> Option<Vec<syn::Meta>> {
    l.parse_args_with(syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated).ok().map(|p| p.into_iter().collect())
}

fn eval_cfg(meta: &syn::Meta) -> Tri {
    match meta {
        syn::Meta::NameValue(nv) if nv.path.is_ident("target_arch") => match &nv.value {
            syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) if s.value() == "wasm32" => Tri::True,
            _ => Tri::Unknown,
        },
        syn::Meta::List(l) if l.path.is_ident("not") => match meta_list(l) {
            Some(v) if v.len() == 1 => eval_cfg(&v[0]).not(),
            _ => Tri::Unknown,
        },
        syn::Meta::List(l) if l.path.is_ident("all") => match meta_list(l) {
            Some(v) => {
                let t: Vec<Tri> = v.iter().map(eval_cfg).collect();
                if t.contains(&Tri::False) {
                    Tri::False
                } else if t.iter().all(|x| *x == Tri::True) {
                    Tri::True
                } else {
                    Tri::Unknown
                }
            }
            None => Tri::Unknown,
        },
        syn::Meta::List(l) if l.path.is_ident("any") => match meta_list(l) {
            Some(v) => {
                let t: Vec<Tri> = v.iter().map(eval_cfg).collect();
                if t.contains(&Tri::True) {
                    Tri::True
                } else if t.iter().all(|x| *x == Tri::False) {
                    Tri::False
                } else {
                    Tri::Unknown
                }
            }
            None => Tri::Unknown,
        },
        _ => Tri::Unknown,
    }
}

/// True when one of the item's own `#[cfg(..)]` attributes is definitely false. `cfg_attr` never gates.
fn attrs_gated(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("cfg") && a.parse_args::<syn::Meta>().is_ok_and(|m| eval_cfg(&m) == Tri::False))
}

/// The value of a `cfg!(..)` test expression (`!` and parentheses allowed), or unknown.
fn cond_tri(e: &syn::Expr) -> Tri {
    match e {
        syn::Expr::Macro(m) if m.mac.path.is_ident("cfg") => syn::parse2::<syn::Meta>(m.mac.tokens.clone()).map_or(Tri::Unknown, |m| eval_cfg(&m)),
        syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Not(_)) => cond_tri(&u.expr).not(),
        syn::Expr::Paren(p) => cond_tri(&p.expr),
        _ => Tri::Unknown,
    }
}

fn item_attrs(i: &syn::Item) -> &[syn::Attribute] {
    use syn::Item;
    match i {
        Item::Const(x) => &x.attrs,
        Item::Enum(x) => &x.attrs,
        Item::ExternCrate(x) => &x.attrs,
        Item::Fn(x) => &x.attrs,
        Item::ForeignMod(x) => &x.attrs,
        Item::Impl(x) => &x.attrs,
        Item::Macro(x) => &x.attrs,
        Item::Mod(x) => &x.attrs,
        Item::Static(x) => &x.attrs,
        Item::Struct(x) => &x.attrs,
        Item::Trait(x) => &x.attrs,
        Item::TraitAlias(x) => &x.attrs,
        Item::Type(x) => &x.attrs,
        Item::Union(x) => &x.attrs,
        Item::Use(x) => &x.attrs,
        _ => &[],
    }
}

fn expr_attrs(e: &syn::Expr) -> &[syn::Attribute] {
    use syn::Expr;
    match e {
        Expr::Array(x) => &x.attrs,
        Expr::Assign(x) => &x.attrs,
        Expr::Async(x) => &x.attrs,
        Expr::Await(x) => &x.attrs,
        Expr::Binary(x) => &x.attrs,
        Expr::Block(x) => &x.attrs,
        Expr::Break(x) => &x.attrs,
        Expr::Call(x) => &x.attrs,
        Expr::Cast(x) => &x.attrs,
        Expr::Closure(x) => &x.attrs,
        Expr::Const(x) => &x.attrs,
        Expr::Continue(x) => &x.attrs,
        Expr::Field(x) => &x.attrs,
        Expr::ForLoop(x) => &x.attrs,
        Expr::Group(x) => &x.attrs,
        Expr::If(x) => &x.attrs,
        Expr::Index(x) => &x.attrs,
        Expr::Infer(x) => &x.attrs,
        Expr::Let(x) => &x.attrs,
        Expr::Lit(x) => &x.attrs,
        Expr::Loop(x) => &x.attrs,
        Expr::Macro(x) => &x.attrs,
        Expr::Match(x) => &x.attrs,
        Expr::MethodCall(x) => &x.attrs,
        Expr::Paren(x) => &x.attrs,
        Expr::Path(x) => &x.attrs,
        Expr::Range(x) => &x.attrs,
        Expr::Reference(x) => &x.attrs,
        Expr::Repeat(x) => &x.attrs,
        Expr::Return(x) => &x.attrs,
        Expr::Struct(x) => &x.attrs,
        Expr::Try(x) => &x.attrs,
        Expr::TryBlock(x) => &x.attrs,
        Expr::Tuple(x) => &x.attrs,
        Expr::Unary(x) => &x.attrs,
        Expr::Unsafe(x) => &x.attrs,
        Expr::While(x) => &x.attrs,
        Expr::Yield(x) => &x.attrs,
        _ => &[],
    }
}

/// A `mod x;` declaration: its name, `#[path]`, the inline modules around it, and whether it is gated off.
struct ModDecl {
    name: String,
    path: Option<String>,
    inline: Vec<String>,
    gated: bool,
}

/// One walk over a parsed file: counts clock reads outside gated-off code and records `mod x;` declarations
/// with the cfg of the item that carries them (and of every enclosing item).
#[derive(Default)]
struct Scan {
    gated: usize,
    inline: Vec<String>,
    reads: usize,
    mods: Vec<ModDecl>,
}

impl Scan {
    fn under(&mut self, gated: bool, f: impl FnOnce(&mut Self)) {
        self.gated += usize::from(gated);
        f(self);
        self.gated -= usize::from(gated);
    }

    fn tokens(&mut self, ts: proc_macro2::TokenStream) {
        use proc_macro2::TokenTree as T;
        let v: Vec<T> = ts.into_iter().collect();
        for (i, t) in v.iter().enumerate() {
            match t {
                T::Group(g) => self.tokens(g.stream()),
                T::Ident(id) if (id == "Instant" || id == "SystemTime") && i + 4 < v.len() => {
                    let colons = matches!((&v[i + 1], &v[i + 2]), (T::Punct(a), T::Punct(b)) if a.as_char() == ':' && b.as_char() == ':');
                    let now = matches!(&v[i + 3], T::Ident(n) if n == "now") && matches!(&v[i + 4], T::Group(g) if g.delimiter() == proc_macro2::Delimiter::Parenthesis);
                    self.reads += usize::from(colons && now && self.gated == 0);
                }
                _ => {}
            }
        }
    }
}

fn is_clock_call(f: &syn::Expr) -> bool {
    let syn::Expr::Path(p) = f else { return false };
    let s: Vec<_> = p.path.segments.iter().rev().take(2).map(|s| s.ident.to_string()).collect();
    s.len() == 2 && s[0] == "now" && (s[1] == "Instant" || s[1] == "SystemTime")
}

impl<'a> syn::visit::Visit<'a> for Scan {
    fn visit_item(&mut self, i: &'a syn::Item) {
        self.under(attrs_gated(item_attrs(i)), |s| syn::visit::visit_item(s, i));
    }
    fn visit_item_mod(&mut self, m: &'a syn::ItemMod) {
        match &m.content {
            Some((_, items)) => {
                self.inline.push(m.ident.to_string());
                for it in items {
                    self.visit_item(it);
                }
                self.inline.pop();
            }
            None => {
                let path = m.attrs.iter().find_map(|a| match &a.meta {
                    syn::Meta::NameValue(nv) if nv.path.is_ident("path") => match &nv.value {
                        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => Some(s.value()),
                        _ => None,
                    },
                    _ => None,
                });
                self.mods.push(ModDecl { name: m.ident.to_string(), path, inline: self.inline.clone(), gated: self.gated > 0 });
            }
        }
    }
    fn visit_impl_item(&mut self, i: &'a syn::ImplItem) {
        let a = match i {
            syn::ImplItem::Const(x) => &x.attrs,
            syn::ImplItem::Fn(x) => &x.attrs,
            syn::ImplItem::Type(x) => &x.attrs,
            syn::ImplItem::Macro(x) => &x.attrs,
            _ => &[][..],
        };
        self.under(attrs_gated(a), |s| syn::visit::visit_impl_item(s, i));
    }
    fn visit_trait_item(&mut self, i: &'a syn::TraitItem) {
        let a = match i {
            syn::TraitItem::Const(x) => &x.attrs,
            syn::TraitItem::Fn(x) => &x.attrs,
            syn::TraitItem::Type(x) => &x.attrs,
            syn::TraitItem::Macro(x) => &x.attrs,
            _ => &[][..],
        };
        self.under(attrs_gated(a), |s| syn::visit::visit_trait_item(s, i));
    }
    fn visit_stmt(&mut self, st: &'a syn::Stmt) {
        let a = match st {
            syn::Stmt::Local(x) => &x.attrs,
            syn::Stmt::Macro(x) => &x.attrs,
            _ => &[][..],
        };
        self.under(attrs_gated(a), |s| syn::visit::visit_stmt(s, st));
    }
    fn visit_arm(&mut self, a: &'a syn::Arm) {
        self.under(attrs_gated(&a.attrs), |s| syn::visit::visit_arm(s, a));
    }
    fn visit_field_value(&mut self, f: &'a syn::FieldValue) {
        self.under(attrs_gated(&f.attrs), |s| syn::visit::visit_field_value(s, f));
    }
    fn visit_expr(&mut self, e: &'a syn::Expr) {
        self.under(attrs_gated(expr_attrs(e)), |s| {
            if let syn::Expr::If(i) = e {
                let t = cond_tri(&i.cond);
                s.visit_expr(&i.cond);
                s.under(t == Tri::False, |s| s.visit_block(&i.then_branch));
                if let Some((_, other)) = &i.else_branch {
                    s.under(t == Tri::True, |s| s.visit_expr(other));
                }
            } else {
                syn::visit::visit_expr(s, e);
            }
        });
    }
    fn visit_expr_call(&mut self, c: &'a syn::ExprCall) {
        self.reads += usize::from(self.gated == 0 && is_clock_call(&c.func));
        syn::visit::visit_expr_call(self, c);
    }
    fn visit_macro(&mut self, m: &'a syn::Macro) {
        self.tokens(m.tokens.clone());
    }
}

fn scan(text: &str, what: &Path) -> Scan {
    let file = syn::parse_file(text).unwrap_or_else(|e| panic!("{}: cannot parse: {e}", what.display()));
    let mut s = Scan { gated: usize::from(attrs_gated(&file.attrs)), ..Scan::default() };
    for item in &file.items {
        syn::visit::Visit::visit_item(&mut s, item);
    }
    s
}

/// Clock reads in a file's text that no cfg of an enclosing item, statement or expression gates off for wasm.
fn ungated_reads(text: &str) -> usize {
    scan(text, Path::new("<text>")).reads
}

fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// Files in the module tree below `src` that are gated off for wasm, found by following `mod` items from the
/// crate roots.
fn module_gated_files(src: &Path) -> BTreeSet<PathBuf> {
    let mut roots: Vec<PathBuf> = ["lib.rs", "main.rs"].iter().map(|f| src.join(f)).filter(|p| p.is_file()).collect();
    if let Ok(rd) = fs::read_dir(src.join("bin")) {
        let mut bins: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "rs")).collect();
        bins.sort();
        roots.extend(bins);
    }
    // (file, directory its child modules live in, gated)
    let mut todo: Vec<(PathBuf, PathBuf, bool)> =
        roots.into_iter().map(|r| (normalize(&r), normalize(r.parent().unwrap()), false)).collect();
    let (mut seen, mut gated, mut open) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    while let Some((file, dir, g)) = todo.pop() {
        if !seen.insert((file.clone(), g)) {
            continue;
        }
        (if g { &mut gated } else { &mut open }).insert(file.clone());
        let Ok(text) = fs::read_to_string(&file) else { continue };
        let file_dir = file.parent().unwrap().to_path_buf();
        for d in scan(&text, &file).mods {
            // an inline module is a directory below the one its file's children live in
            let base = d.inline.iter().fold(dir.clone(), |b, n| b.join(n));
            let candidates = match &d.path {
                Some(p) if d.inline.is_empty() => vec![file_dir.join(p)],
                Some(p) => vec![base.join(p)],
                None => vec![base.join(format!("{}.rs", d.name)), base.join(&d.name).join("mod.rs")],
            };
            let Some(child) = candidates.into_iter().map(|c| normalize(&c)).find(|c| c.is_file()) else { continue };
            let is_mod_rs = child.file_name().is_some_and(|f| f == "mod.rs") || d.path.is_some(); // a #[path] file owns its directory like mod.rs
            let child_dir = if is_mod_rs { child.parent().unwrap().to_path_buf() } else { child.with_extension("") };
            todo.push((child, child_dir, g || d.gated));
        }
    }
    gated.difference(&open).cloned().collect()
}

/// Ungated clock reads per file (relative to `base`) for every `.rs` file below `src`.
fn counted_in(base: &Path, src: &Path) -> BTreeMap<String, usize> {
    let mut files = Vec::new();
    rust_files(src, &mut files);
    let skip = module_gated_files(src);
    files
        .iter()
        .filter(|p| !skip.contains(&normalize(p)))
        .filter_map(|p| {
            let n = ungated_reads(&fs::read_to_string(p).ok()?);
            (n > 0).then(|| (p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), n))
        })
        .collect()
}

fn measured() -> BTreeMap<String, usize> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    counted_in(root, &root.join("src"))
}

fn recorded() -> BTreeMap<String, usize> {
    let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/wasm_clock_sites.txt")).unwrap();
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (f, n) = l.split_once(' ').unwrap();
            (f.to_string(), n.trim().parse().unwrap())
        })
        .collect()
}

#[test]
fn clock_reads_in_src_match_the_recorded_list() {
    let (now, then) = (measured(), recorded());
    let mut problems = Vec::new();
    for (f, n) in &now {
        match then.get(f) {
            None => problems.push(format!("{f}: {n} new clock read(s); wasm32 panics on them (see the module docs)")),
            Some(m) if n > m => problems.push(format!("{f}: {n} clock reads, {m} recorded; gate the new one or use a clock port")),
            Some(m) if n < m => problems.push(format!("{f}: {n} clock reads, {m} recorded; lower the count in tests/wasm_clock_sites.txt")),
            _ => {}
        }
    }
    for f in then.keys().filter(|f| !now.contains_key(*f)) {
        problems.push(format!("{f}: no clock reads any more; delete its line from tests/wasm_clock_sites.txt"));
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn a_read_behind_the_wasm_cfg_is_not_counted_and_a_bare_one_is() {
    assert_eq!(ungated_reads("fn f() { let t = std::time::Instant::now(); }"), 1);
    assert_eq!(ungated_reads("fn f() {\n    #[cfg(not(target_arch = \"wasm32\"))]\n    let t = SystemTime::now();\n}"), 0);
    assert_eq!(ungated_reads("// Instant::now() in a comment"), 0);
}

fn tree(tag: &str, files: &[(&str, &str)]) -> (PathBuf, BTreeMap<String, usize>) {
    let base = std::env::temp_dir().join(format!("wasm_clock_gate_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    for (f, text) in files {
        let p = base.join("src").join(f);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let counted = counted_in(&base, &base.join("src"));
    let _ = fs::remove_dir_all(&base);
    (base, counted)
}

const READ: &str = "fn f() { let t = std::time::Instant::now(); }\n";
const NOT_WASM: &str = "#[cfg(not(target_arch = \"wasm32\"))]\n";

#[test]
fn a_read_in_a_module_gated_off_for_wasm_is_not_counted() {
    let lib = format!("{NOT_WASM}mod native;\nmod other;\n");
    let (_, c) = tree("gated", &[("lib.rs", &lib), ("native.rs", READ), ("other.rs", "")]);
    assert!(c.is_empty(), "{c:?}");
}

#[test]
fn a_read_in_a_submodule_of_a_gated_module_is_not_counted() {
    let lib = format!("{NOT_WASM}pub mod native;\n");
    let (_, c) = tree(
        "sub",
        &[("lib.rs", &lib), ("native/mod.rs", "mod deep;\nmod flat;\n"), ("native/deep.rs", READ), ("native/flat/mod.rs", "mod leaf;\n"), ("native/flat/leaf.rs", READ)],
    );
    assert!(c.is_empty(), "{c:?}");
    let lib = format!("{NOT_WASM}mod parent;\n");
    let (_, c) = tree("sub2", &[("lib.rs", &lib), ("parent.rs", "mod child;\n"), ("parent/child.rs", READ)]);
    assert!(c.is_empty(), "{c:?}");
}

#[test]
fn a_read_in_a_module_that_is_not_gated_is_counted() {
    let (_, c) = tree("open", &[("lib.rs", "mod live;\n"), ("live.rs", "mod inner;\n"), ("live/inner.rs", READ)]);
    assert_eq!(c.get("src/live/inner.rs"), Some(&1), "{c:?}");
    // the cfg must sit within two lines of the mod item, and a gated sibling does not gate this one
    let lib = format!("{NOT_WASM}mod native;\n\n\n\nmod live;\n");
    let (_, c) = tree("far", &[("lib.rs", &lib), ("native.rs", READ), ("live.rs", READ)]);
    assert_eq!(c.keys().collect::<Vec<_>>(), ["src/live.rs"], "{c:?}");
}

#[test]
fn a_positive_wasm_cfg_on_a_module_does_not_gate_it() {
    // Both kinds in one tree: an empty gated set counts `native` (red), and gating everything drops `web` (red).
    let lib = format!("#[cfg(target_arch = \"wasm32\")]\nmod web;\n{NOT_WASM}mod native;\n");
    let (_, c) = tree("positive", &[("lib.rs", &lib), ("web.rs", READ), ("native.rs", READ)]);
    assert_eq!(c.keys().collect::<Vec<_>>(), ["src/web.rs"], "{c:?}");
}

fn counted_files(tag: &str, files: &[(&str, &str)]) -> Vec<String> {
    tree(tag, files).1.into_keys().collect()
}

// ---- module attachment: attributes belong to the item that carries them, never to a neighbor ----

#[test]
fn stacked_attributes_and_doc_comments_between_the_cfg_and_the_mod_still_gate() {
    let lib = format!("{NOT_WASM}#[allow(dead_code)]\n/// documented\n#[allow(unused)]\nmod native;\n");
    assert!(counted_files("stacked", &[("lib.rs", &lib), ("native.rs", READ)]).is_empty());
}

#[test]
fn blank_lines_between_the_cfg_and_the_mod_still_gate() {
    let lib = format!("{NOT_WASM}\n\n\n\nmod native;\n");
    assert!(counted_files("blank", &[("lib.rs", &lib), ("native.rs", READ)]).is_empty());
}

#[test]
fn a_cfg_on_the_same_line_as_the_mod_gates() {
    let lib = "#[cfg(not(target_arch = \"wasm32\"))] mod native;\n#[cfg(not(target_arch = \"wasm32\"))] pub(crate) mod native2;\n";
    assert!(counted_files("sameline", &[("lib.rs", lib), ("native.rs", READ), ("native2.rs", READ)]).is_empty());
}

#[test]
fn cfg_all_with_a_not_wasm_term_gates() {
    let lib = "#[cfg(all(not(target_arch = \"wasm32\"), feature = \"cli\"))]\nmod native;\n";
    assert!(counted_files("all", &[("lib.rs", lib), ("native.rs", READ)]).is_empty());
}

#[test]
fn cfg_any_with_an_unknown_term_does_not_gate() {
    let lib = "#[cfg(any(not(target_arch = \"wasm32\"), feature = \"x\"))]\nmod maybe;\n";
    assert_eq!(counted_files("any", &[("lib.rs", lib), ("maybe.rs", READ)]), ["src/maybe.rs"]);
    // a not() of an unknown term is unknown too
    let lib = "#[cfg(not(feature = \"x\"))]\nmod maybe;\n";
    assert_eq!(counted_files("notunk", &[("lib.rs", lib), ("maybe.rs", READ)]), ["src/maybe.rs"]);
}

#[test]
fn cfg_all_with_a_positive_wasm_term_is_gated_off_only_when_a_term_is_definitely_false() {
    let lib = "#[cfg(all(target_arch = \"wasm32\", not(target_arch = \"wasm32\")))]\nmod never;\n#[cfg(all(target_arch = \"wasm32\", feature = \"x\"))]\nmod maybe;\n";
    assert_eq!(counted_files("allpos", &[("lib.rs", lib), ("never.rs", READ), ("maybe.rs", READ)]), ["src/maybe.rs"]);
}

#[test]
fn a_conditional_cfg_attr_never_gates() {
    let lib = "#[cfg_attr(feature = \"x\", cfg(not(target_arch = \"wasm32\")))]\nmod live;\n";
    assert_eq!(counted_files("cfgattr", &[("lib.rs", lib), ("live.rs", READ)]), ["src/live.rs"]);
}

#[test]
fn a_cfg_in_a_comment_or_a_string_gates_nothing() {
    let lib = "// formerly #[cfg(not(target_arch = \"wasm32\"))]\n\nmod live;\n/* #[cfg(not(target_arch = \"wasm32\"))] */\nmod live2;\nconst S: &str = \"#[cfg(not(target_arch = \\\"wasm32\\\"))]\";\nmod live3;\n";
    assert_eq!(
        counted_files("comment", &[("lib.rs", lib), ("live.rs", READ), ("live2.rs", READ), ("live3.rs", READ)]),
        ["src/live.rs", "src/live2.rs", "src/live3.rs"]
    );
}

#[test]
fn a_cfg_on_a_neighboring_item_does_not_gate_the_mod() {
    let lib = format!("{NOT_WASM}fn native_only() {{}}\nmod live;\n");
    assert_eq!(counted_files("neighbor", &[("lib.rs", &lib), ("live.rs", READ)]), ["src/live.rs"]);
}

#[test]
fn the_interpreter_sched_neighbor_case_keeps_sched_counted() {
    // src/interpreter/mod.rs on PR #35: the cfg sits two lines above `mod sched;` and belongs to `test_watchdog`.
    let interp = format!("{NOT_WASM}pub mod test_watchdog;\nmod sched;\n");
    let files = [("lib.rs", "pub mod interpreter;\n"), ("interpreter/mod.rs", interp.as_str()), ("interpreter/test_watchdog.rs", READ), ("interpreter/sched.rs", READ)];
    assert_eq!(counted_files("sched", &files), ["src/interpreter/sched.rs"]);
}

#[test]
fn a_cfg_on_an_inline_module_gates_the_modules_declared_inside_it() {
    let lib = format!("{NOT_WASM}mod native {{\n    mod deep;\n}}\n");
    assert!(counted_files("inlinegate", &[("lib.rs", &lib), ("native/deep.rs", READ)]).is_empty());
    let lib = format!("{NOT_WASM}mod native {{\n    mod mid {{\n        mod deep;\n    }}\n}}\n");
    assert!(counted_files("inlinegate2", &[("lib.rs", &lib), ("native/mid/deep.rs", READ)]).is_empty());
}

#[test]
fn a_mod_inside_an_inline_module_resolves_below_the_inline_modules_directory() {
    // `outer::deep` is src/outer/deep.rs; the top-level `deep` is src/deep.rs and is a different file.
    let lib = format!("mod deep;\n{NOT_WASM}mod outer {{\n    mod deep;\n}}\n");
    let files = [("lib.rs", lib.as_str()), ("deep.rs", READ), ("outer/deep.rs", READ)];
    assert_eq!(counted_files("inlinepath", &files), ["src/deep.rs"]);
    // in a non-mod-rs file the inline module's directory sits below the file's own directory
    let lib = "mod host;\n".to_string();
    let host = format!("{NOT_WASM}mod outer {{\n    mod deep;\n}}\n");
    let files = [("lib.rs", lib.as_str()), ("host.rs", host.as_str()), ("host/outer/deep.rs", READ)];
    assert!(counted_files("inlinehost", &files).is_empty());
}

#[test]
fn a_path_attribute_inside_an_inline_module_is_relative_to_its_directory() {
    let lib = format!("{NOT_WASM}mod outer {{\n    #[path = \"elsewhere.rs\"]\n    mod deep;\n}}\n");
    assert!(counted_files("inlinepathattr", &[("lib.rs", &lib), ("outer/elsewhere.rs", READ)]).is_empty());
}

#[test]
fn a_path_attribute_far_above_the_mod_is_still_its_path() {
    let lib = format!("#[path = \"weird.rs\"]\n#[allow(dead_code)]\n/// doc\n/// doc\n{NOT_WASM}mod native;\n");
    // native.rs is not the module's file: only weird.rs is gated
    assert_eq!(counted_files("farpath2", &[("lib.rs", &lib), ("weird.rs", READ), ("native.rs", READ)]), ["src/native.rs"]);
}

#[test]
fn an_inner_cfg_attribute_in_a_module_file_gates_the_file_and_its_children() {
    let files = [("lib.rs", "mod native;\n"), ("native.rs", "#![cfg(not(target_arch = \"wasm32\"))]\n\n\n\nmod deep;\n"), ("native/deep.rs", READ)];
    assert!(counted_files("inner", &files).is_empty());
}

#[test]
fn a_file_reached_by_a_gated_and_an_ungated_path_stays_counted() {
    let lib = format!("{NOT_WASM}#[path = \"shared.rs\"]\nmod a;\n#[path = \"shared.rs\"]\nmod b;\n");
    assert_eq!(counted_files("dual", &[("lib.rs", &lib), ("shared.rs", READ)]), ["src/shared.rs"]);
}

#[test]
fn a_self_referencing_module_terminates() {
    let lib = "#[path = \"lib.rs\"]\nmod again;\n";
    let _ = counted_files("cycle", &[("lib.rs", lib)]);
}

// ---- read level: the same walk, the same evaluator ----

#[test]
fn a_read_behind_a_positive_wasm_cfg_is_counted() {
    let src = "#[cfg(target_arch = \"wasm32\")]\nfn f() { let t = Instant::now(); }\n";
    assert_eq!(counted_files("posread", &[("lib.rs", src)]), ["src/lib.rs"]);
    let src = "fn f() {\n    #[cfg(target_arch = \"wasm32\")]\n    let t = Instant::now();\n}\n";
    assert_eq!(counted_files("posread2", &[("lib.rs", src)]), ["src/lib.rs"]);
    let src = "fn f() { if cfg!(target_arch = \"wasm32\") { let t = Instant::now(); } }\n";
    assert_eq!(counted_files("posread3", &[("lib.rs", src)]), ["src/lib.rs"]);
}

#[test]
fn a_cfg_on_a_neighboring_item_does_not_exempt_a_read() {
    let src = format!("{NOT_WASM}fn native_only() {{}}\nfn live() {{ let t = Instant::now(); }}\n");
    assert_eq!(counted_files("nbread", &[("lib.rs", &src)]), ["src/lib.rs"]);
}

#[test]
fn a_read_deep_inside_a_not_wasm_item_is_not_counted() {
    let src = format!("{NOT_WASM}fn f() {{\n    let a = 1;\n    let b = 2;\n    let c = 3;\n    let t = std::time::Instant::now();\n}}\n");
    assert!(counted_files("deepfn", &[("lib.rs", &src)]).is_empty());
    let src = format!("struct S;\n{NOT_WASM}impl S {{\n    fn f(&self) {{\n        let t = SystemTime::now();\n    }}\n}}\n");
    assert!(counted_files("deepimpl", &[("lib.rs", &src)]).is_empty());
    let src = "fn f() {\n    #[cfg(not(target_arch = \"wasm32\"))]\n    let t = Instant::now();\n    #[cfg(not(target_arch = \"wasm32\"))]\n    {\n        let u = Instant::now();\n    }\n    if cfg!(not(target_arch = \"wasm32\")) { let v = Instant::now(); }\n}\n";
    assert!(counted_files("deepstmt", &[("lib.rs", src)]).is_empty());
    // the else branch of a positive cfg! test is the non-wasm one
    let src = "fn f() { if cfg!(target_arch = \"wasm32\") { } else { let v = Instant::now(); } }\n";
    assert!(counted_files("elsebranch", &[("lib.rs", src)]).is_empty());
}

#[test]
fn a_read_behind_an_unknown_cfg_is_counted_and_text_that_only_looks_like_a_read_is_not() {
    let src = "#[cfg(feature = \"x\")]\nfn f() { let t = Instant::now(); }\n";
    assert_eq!(counted_files("unkread", &[("lib.rs", src)]), ["src/lib.rs"]);
    let src = "fn f() { let s = \"Instant::now()\"; /* SystemTime::now() */ }\n";
    assert!(counted_files("strread", &[("lib.rs", src)]).is_empty());
    let src = "fn f() { println!(\"{:?}\", Instant::now()); }\n";
    assert_eq!(counted_files("macroread", &[("lib.rs", src)]), ["src/lib.rs"]);
}

#[test]
fn not_all_and_any_combine_the_known_and_unknown_terms_exactly() {
    let lib = "\
#[cfg(not(all(target_arch = \"wasm32\", target_arch = \"wasm32\")))]
mod a;
#[cfg(not(any(target_arch = \"wasm32\", feature = \"x\")))]
mod b;
#[cfg(any(not(target_arch = \"wasm32\"), not(target_arch = \"wasm32\")))]
mod c;
#[cfg(not(all(target_arch = \"wasm32\", feature = \"x\")))]
mod d;
#[cfg(all())]
mod e;
";
    let files = [("lib.rs", lib), ("a.rs", READ), ("b.rs", READ), ("c.rs", READ), ("d.rs", READ), ("e.rs", READ)];
    assert_eq!(counted_files("combine", &files), ["src/d.rs", "src/e.rs"]);
}

#[test]
fn a_negated_cfg_test_and_a_gated_method_are_not_counted() {
    let src = "fn f() { if !cfg!(target_arch = \"wasm32\") { let v = Instant::now(); } }\n";
    assert!(counted_files("negcfg", &[("lib.rs", src)]).is_empty());
    let src = "struct S;\nimpl S {\n    #[cfg(not(target_arch = \"wasm32\"))]\n    fn f(&self) { let t = Instant::now(); }\n    fn g(&self) { let t = Instant::now(); }\n}\n";
    assert_eq!(counted_files("method", &[("lib.rs", src)]), ["src/lib.rs"]);
    let src = "trait T {\n    #[cfg(not(target_arch = \"wasm32\"))]\n    fn f(&self) { let t = Instant::now(); }\n}\n";
    assert!(counted_files("traitmethod", &[("lib.rs", src)]).is_empty());
    let src = "struct S;\nimpl S {\n    #[cfg(not(target_arch = \"wasm32\"))]\n    fn f(&self) { let t = Instant::now(); }\n}\n";
    assert!(counted_files("methodonly", &[("lib.rs", src)]).is_empty());
}
