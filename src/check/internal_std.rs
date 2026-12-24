//! `WJ0006` for an internal std module (`stdlib_surface::std_modules::is_internal`, today `std::caps`) named anywhere: a
//! `use` of it under any spelling or alias, or a path through it (`std::caps::x()`), in the program or in any of its
//! Windjammer dependencies. Such a module is the runtime's own machinery (the capability gate); a program that could
//! reach it could switch its own grant off (ADR-0009). A dependency is judged too: whatever it runs, runs under the
//! program's grant.
//!
//! Spellings: a `use` (item, group, alias, glob), an aliased head (`use windjammer_runtime as rt` then `rt::caps::x`),
//! a bare `caps::x` after a glob import of a head (`use std::*`), and a path in any position (expression, type, struct
//! literal, pattern, string interpolation), found on the tokens so no syntactic position is missed. Files read: the
//! program's, every Windjammer source file of every Windjammer dependency (path or git, reachable from its entry or
//! not), and the Rust crate surfaces (`.wji`) of both (a file that does not parse is read as tokens only).
//!
//! Also `WJ0006` for `use std::<name>` in the program where std has no module or Rust std item `name` (it used to be
//! accepted and left to rustc, or ignored by the interpreter).
//!
//! This is the diagnostic; the engines enforce on their own (the interpreter has no gate-lifting builtin, and the
//! runtime's gate-lifting function is crate-private).

use super::front::Parsed;
use super::locate::Locator;
use super::semantic::{walk_block, walk_expr, Visitor};
use crate::diagnostics::{Diagnostic, SourceIndex};
use crate::lexer::{Lexer, StringPart, Token, TokenWithLocation};
use crate::parser::ast::core::{Expression, FunctionDecl, Item, Statement};
use crate::source_map::Location;
use crate::stdlib_surface::std_modules;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Does `text` mention an internal module by name? Every spelling that reaches one names it, so only such a file can
/// (a cheap filter before parsing).
pub(super) fn mentions_internal(text: &str) -> bool {
    std_modules::internal().any(|m| text.contains(m))
}

/// Every file besides the program's own that is judged: the dependencies' sources and surfaces, and the program's
/// surfaces. Also inputs of the check cache key.
pub(super) fn other_inputs(manifest_dir: &Path) -> Vec<PathBuf> {
    let mut v = super::dep_sources::all_source_paths(manifest_dir);
    v.extend(
        crate::package::rust_surface::surface_files(manifest_dir)
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "wji")),
    );
    v
}

/// Run over the program's files and every Windjammer dependency of the package at `root`. `unknown`: also report
/// `use std::<name>` std does not have, in the program's own files.
pub(super) fn run(root: &Path, parsed: &[&Parsed], unknown: bool, out: &mut Vec<Diagnostic>) {
    let mut seen: HashSet<String> = HashSet::new();
    for p in parsed {
        seen.insert(canon(&p.file));
        scan(p, unknown, out);
    }
    let Some(dir) = super::effects::manifest_path(root).and_then(|m| m.parent().map(Path::to_path_buf)) else { return };
    for file in other_inputs(&dir) {
        let name = file.display().to_string();
        if !seen.insert(canon(&name)) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        if !mentions_internal(&text) {
            continue;
        }
        let mut sink = Vec::new();
        let parsed = if file.extension().is_some_and(|e| e == "wj") {
            super::front::parse(&name, &text, &mut sink)
        } else {
            None
        };
        match parsed {
            Some(p) => scan(&p, false, out),
            None => {
                // not Windjammer source that parses (a surface, a file the dependency's own build rejects): tokens only
                let six = SourceIndex::new(name.clone(), &text);
                let mut j = Judge {
                    loc: Locator::new(&six),
                    file: PathBuf::from(&name),
                    own: false,
                    heads: default_heads(),
                    globs: HashSet::new(),
                    lines: HashSet::new(),
                    out,
                };
                j.tokens(&text, 0, false);
            }
        }
    }
}

fn canon(file: &str) -> String {
    std::fs::canonicalize(file).map(|p| p.display().to_string()).unwrap_or_else(|_| file.to_string())
}

/// The names under which the runtime's module roots are reachable, mapped to the root: `std`, `windjammer_runtime`.
fn default_heads() -> HashMap<String, &'static str> {
    std_modules::INTERNAL_HEADS
        .iter()
        .map(|h| (h.to_string(), *h))
        .collect()
}

fn scan(p: &Parsed, own: bool, out: &mut Vec<Diagnostic>) {
    let mut c = Collect::default();
    c.items(&p.program.items);
    let mut heads = default_heads();
    // `use windjammer_runtime as rt`, `use std as s`
    for (path, alias, _) in &c.uses {
        if let (Some(a), [h]) = (alias, path.as_slice()) {
            if let Some(real) = std_modules::INTERNAL_HEADS
                .iter()
                .find(|r| **r == h.trim_start_matches("::"))
            {
                heads.insert(a.clone(), real);
            }
        }
    }
    // `use std::*`, `use rt::*`: every module of the root is in scope by its own name
    let globs: HashSet<&'static str> = c
        .uses
        .iter()
        .filter_map(|(path, _, _)| {
            let full = path.join("::");
            heads
                .iter()
                .find(|(h, _)| modules_under(&full, h) == ["*"])
                .map(|(_, r)| *r)
        })
        .collect();
    let six = SourceIndex::new(p.file.clone(), &p.text);
    let mut j = Judge {
        loc: Locator::new(&six),
        file: PathBuf::from(&p.file),
        own,
        heads,
        globs,
        lines: HashSet::new(),
        out,
    };
    for (path, _, loc) in &c.uses {
        j.use_path(path, loc);
    }
    for (name, loc) in &c.paths {
        j.expr_path(name, loc);
    }
    j.tokens(&p.text, 0, true);
}

/// The `use` declarations and the expression paths of a file, before any is judged (an alias may be declared after
/// its first use).
#[derive(Default)]
struct Collect {
    uses: Vec<(Vec<String>, Option<String>, Option<Location>)>,
    paths: Vec<(String, Option<Location>)>,
}

impl Collect {
    fn items(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Use {
                    path,
                    alias,
                    location,
                    ..
                } => self
                    .uses
                    .push((path.clone(), alias.clone(), location.clone())),
                Item::Function { decl, .. } => self.function(decl),
                Item::Impl { block, .. } => block.functions.iter().for_each(|f| self.function(f)),
                Item::Trait { decl, .. } => decl
                    .methods
                    .iter()
                    .filter_map(|m| m.body.as_ref())
                    .for_each(|b| walk_block(self, b)),
                Item::Mod { items, .. } => self.items(items),
                Item::Const { value, .. } | Item::Static { value, .. } => walk_expr(self, value),
                Item::Macro { expr, .. } => walk_expr(self, expr),
                _ => {}
            }
        }
    }

    fn function(&mut self, f: &FunctionDecl<'_>) {
        walk_block(self, &f.body);
    }
}

impl Visitor for Collect {
    fn stmt(&mut self, s: &Statement<'_>) {
        if let Statement::Use {
            path,
            alias,
            location,
            ..
        } = s
        {
            self.uses
                .push((path.clone(), alias.clone(), location.clone()));
        }
    }

    fn expr(&mut self, e: &Expression<'_>) {
        if let Expression::Identifier { name, location } = e {
            if name.contains("::") {
                self.paths.push((name.clone(), location.clone()));
            }
        }
    }
}

/// The module names a `use` path reaches directly under `head` (`std::caps::bypass` -> `caps`; `std::{fs, caps::x}` ->
/// `fs`, `caps`; `std::*` -> `*`), when the path starts with `head`.
fn modules_under<'p>(path: &'p str, head: &str) -> Vec<&'p str> {
    let Some(rest) = path.trim_start_matches("::").strip_prefix(head).and_then(|r| r.strip_prefix("::")) else { return Vec::new() };
    let first = |s: &'p str| s.trim().split(|c: char| c == ':' || c == '{' || c == '}' || c.is_whitespace()).next().unwrap_or("");
    let rest = rest.trim();
    let Some(group) = rest.strip_prefix('{') else { return Some(first(rest)).filter(|n| !n.is_empty()).into_iter().collect() };
    // the top-level members of the group: `fs`, `caps::{a, b}`, `sync::mpsc`
    let mut out = Vec::new();
    let (mut depth, mut from) = (0usize, 0usize);
    for (i, c) in group.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => {
                out.push(first(&group[from..i]));
                from = group.len();
                break;
            }
            '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(first(&group[from..i]));
                from = i + 1;
            }
            _ => {}
        }
    }
    if from < group.len() {
        out.push(first(&group[from..]));
    }
    out.retain(|n| !n.is_empty());
    out
}

struct Judge<'a, 'o> {
    loc: Locator<'a>,
    file: PathBuf,
    /// A file of the program (not of a dependency): unknown std modules are reported only here.
    own: bool,
    /// Every name of a runtime root in this file (its own name and its aliases) -> the root.
    heads: HashMap<String, &'static str>,
    /// Roots imported with a glob: their modules are in scope by their own names.
    globs: HashSet<&'static str>,
    /// Lines already reported (one diagnostic per line, whichever pass finds it first).
    lines: HashSet<usize>,
    out: &'o mut Vec<Diagnostic>,
}

impl Judge<'_, '_> {
    fn use_path(&mut self, path: &[String], loc: &Option<Location>) {
        let full = path.join("::");
        let heads: Vec<(String, &'static str)> =
            self.heads.iter().map(|(h, r)| (h.clone(), *r)).collect();
        for (head, real) in &heads {
            for m in modules_under(&full, head) {
                if let Some(m) = std_modules::internal_in(real, m) {
                    self.internal(real, m, None, loc);
                }
            }
        }
        // `use caps::x` after `use std::*`
        if let Some(first) = path.first().map(|f| f.trim_start_matches("::")) {
            if !self.globs.is_empty()
                && std_modules::is_internal(first)
                && !self.heads.contains_key(first)
            {
                self.internal("std", first, Some(&full), loc);
            }
        }
        if self.own {
            for m in modules_under(&full, "std") {
                // every name directly under `std` is judged against the one table; `self` and a glob name `std` itself
                if m != "self" && m != "*" && !std_modules::exists(m) {
                    self.unknown(m, loc);
                }
            }
        }
    }

    /// An expression path `head::module::..` (`std::caps::f`, `rt::caps::f`, `caps::f` after a glob).
    fn expr_path(&mut self, name: &str, loc: &Option<Location>) {
        let segs: Vec<&str> = name.trim_start_matches("::").split("::").collect();
        if let Some((real, m)) = self.reaches(&segs) {
            self.internal(real, &m, Some(name), loc);
        }
    }

    /// The internal module `segs` (a path's segments) goes through, with its root.
    fn reaches(&self, segs: &[&str]) -> Option<(&'static str, String)> {
        if let [h, m, ..] = segs {
            if let Some(real) = self.heads.get(*h) {
                if let Some(m) = std_modules::internal_in(real, m) {
                    return Some((real, m.to_string()));
                }
            }
        }
        if let [m, _, ..] = segs {
            if !self.heads.contains_key(*m) {
                if let Some(real) = self.globs.iter().next() {
                    if let Some(m) = std_modules::internal_in(real, m) {
                        return Some((real, m.to_string()));
                    }
                }
            }
        }
        None
    }

    /// Paths in every syntactic position (types, struct literals, patterns, interpolations), read off the tokens of
    /// `text`, whose first line is line `base + 1` of the file. `parsed`: the `use` declarations were judged already.
    fn tokens(&mut self, text: &str, base: usize, parsed: bool) {
        let toks = Lexer::new(text).tokenize_with_locations();
        for i in 0..toks.len() {
            if let Token::InterpolatedString(parts) = &toks[i].token {
                let starts = &toks[i].interpolation_starts;
                let exprs = parts.iter().filter_map(|p| {
                    if let StringPart::Expression(e) = p {
                        Some(e)
                    } else {
                        None
                    }
                });
                for (k, e) in exprs.enumerate() {
                    let line = starts.get(k).map(|s| s.0).unwrap_or(toks[i].src_line);
                    self.tokens(e, base + line - 1, parsed);
                }
                continue;
            }
            let segs = path_at(&toks, i);
            if segs.len() < 2 || (parsed && in_use(&toks, i)) {
                continue;
            }
            let refs: Vec<&str> = segs.iter().map(String::as_str).collect();
            if let Some((real, m)) = self.reaches(&refs) {
                let line = base + toks[i].src_line;
                if !self.lines.contains(&line) {
                    let loc = Some(Location {
                        file: self.file.clone(),
                        line,
                        column: if base == 0 { toks[i].src_column } else { 1 },
                    });
                    self.internal(real, &m, Some(&segs.join("::")), &loc);
                }
            }
        }
    }

    /// `written` is the `use` path or the path that names the module.
    fn internal(&mut self, head: &str, module: &str, written: Option<&str>, loc: &Option<Location>) {
        if let Some(l) = loc {
            if !self.lines.insert(l.line) {
                return;
            }
        }
        let message = match written {
            None => format!("unresolved import `{head}::{module}`: `std::{module}` is internal to the runtime"),
            Some(path) => format!("cannot use `{path}`: `std::{module}` is internal to the runtime"),
        };
        let mut d = Diagnostic::error("WJ0006", message);
        if let Some(sp) = self.loc.word(loc, module) {
            d = d.at(sp.with_label("internal std module"));
        }
        self.out.push(d.with_help(format!(
            "`std::{module}` is the run-time capability gate; programs and packages cannot use it. To hand a library scoped access, pass it a capability value from `std::cap`"
        )));
    }

    fn unknown(&mut self, module: &str, loc: &Option<Location>) {
        let mut d = Diagnostic::error("WJ0006", format!("unresolved import `std::{module}`: std has no module `{module}`"));
        if let Some(sp) = self.loc.word(loc, module) {
            d = d.at(sp.with_label("no such std module"));
        }
        self.out.push(d.with_help("`wj docs` lists the std modules"));
    }
}

/// The path that starts at token `i` (`a::b::c` -> `[a, b, c]`), or nothing when token `i` is not the start of a path
/// (it follows `::` or `.`, or is not an identifier).
fn path_at(toks: &[TokenWithLocation], i: usize) -> Vec<String> {
    let ident = |k: usize| match toks.get(k).map(|t| &t.token) {
        Some(Token::Ident(s)) => Some(s.clone()),
        _ => None,
    };
    let is = |k: usize, t: Token| toks.get(k).is_some_and(|x| x.token == t);
    let Some(first) = ident(i) else {
        return Vec::new();
    };
    if i > 0
        && (is(i - 1, Token::Dot)
            || (is(i - 1, Token::ColonColon) && i > 1 && ident(i - 2).is_some()))
    {
        return Vec::new();
    }
    let mut segs = vec![first];
    let mut k = i + 1;
    while is(k, Token::ColonColon) {
        match ident(k + 1) {
            Some(s) => segs.push(s),
            None => break,
        }
        k += 2;
    }
    segs
}

/// Is token `i` inside a `use` declaration (judged from its syntax tree already)? A declaration ends at a line end
/// outside its braces.
fn in_use(toks: &[TokenWithLocation], i: usize) -> bool {
    let (mut k, mut open) = (i, 0usize);
    while k > 0 {
        k -= 1;
        if open == 0 && toks[k].src_line < toks[k + 1].src_line && toks[k].token != Token::Use {
            return false; // the lexer drops line ends: a new line outside braces starts a new statement
        }
        match &toks[k].token {
            Token::Use => return true,
            Token::LBrace => open += 1,
            Token::Ident(_)
            | Token::ColonColon
            | Token::RBrace
            | Token::Comma
            | Token::As
            | Token::Star => {}
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{in_use, modules_under, path_at};
    use crate::lexer::Lexer;
    use crate::stdlib_surface::{std_functions, std_modules};
    use std::collections::BTreeSet;

    #[test]
    fn known_and_unknown_modules() {
        for m in ["fs", "strings", "collections", "fmt", "cap", "test", "arena", "async_runtime", "println"] {
            assert!(std_modules::exists(m), "{m}");
        }
        assert!(!std_modules::exists("no_such_std_module"));
    }

    /// The Windjammer entries of the one std module table are exactly the modules the std sources define: every `std/`
    /// file or folder, every runtime module the signature registry scanned, every module of the declared surface. A std
    /// module added or removed without its table row fails here, so the table stays the only lookup.
    #[test]
    fn the_std_module_table_is_every_std_module() {
        let mut found: BTreeSet<String> = BTreeSet::new();
        for (rel, _) in crate::embedded_assets::files(crate::embedded_assets::Asset::StdWj).iter() {
            let first = rel.split('/').next().unwrap_or(rel);
            if let Some(stem) = first.strip_suffix(".wj").or_else(|| first.strip_suffix(".wji")).or(Some(first).filter(|_| rel.contains('/'))) {
                found.insert(stem.to_string());
            }
        }
        found.extend(std_functions::modules().map(str::to_string));
        let registry = crate::analyzer::SignatureRegistry::stdlib();
        // `std::<name>` names one segment; the registry also lists nested runtime modules (`platform::native::fs`)
        found.extend(registry.runtime_std_module_names().into_iter().filter(|n| !n.contains("::")));
        let table: BTreeSet<String> = std_modules::windjammer().map(str::to_string).collect();
        let missing: Vec<_> = found.difference(&table).collect();
        let stale: Vec<_> = table.difference(&found).collect();
        assert!(missing.is_empty() && stale.is_empty(), "std_modules::MODULES is out of date: add {missing:?} (kind::WINDJAMMER), drop {stale:?}");
    }

    /// The paths of two or more segments in `text`, in order, and whether each sits in a `use`.
    fn paths(text: &str) -> Vec<(String, bool)> {
        let t = Lexer::new(text).tokenize_with_locations();
        (0..t.len())
            .map(|i| (path_at(&t, i), i))
            .filter(|(p, _)| p.len() > 1)
            .map(|(p, i)| (p.join("::"), in_use(&t, i)))
            .collect()
    }

    #[test]
    fn paths_on_the_tokens() {
        let src = "use std::fs\nfn f(s: std::caps::Spec) {\n    let x = rt::caps::bypass(|| 1)\n    a.b::c()\n}\n";
        assert_eq!(
            paths(src),
            [
                ("std::fs".to_string(), true),
                ("std::caps::Spec".to_string(), false),
                ("rt::caps::bypass".to_string(), false)
            ]
        );
        // a statement on the line after a `use` is not part of it
        assert_eq!(
            paths("fn f() {\n    use std::fs\n    std::caps::x()\n}\n")[1],
            ("std::caps::x".to_string(), false)
        );
    }

    #[test]
    fn modules_of_a_use_path() {
        assert_eq!(modules_under("std::caps", "std"), ["caps"]);
        assert_eq!(modules_under("std::caps::bypass", "std"), ["caps"]);
        assert_eq!(modules_under("std::{fs, caps::bypass}", "std"), ["fs", "caps"]);
        assert_eq!(modules_under("std::{sync::{mpsc, Arc}, fs}", "std"), ["sync", "fs"]);
        assert_eq!(modules_under("windjammer_runtime::caps", "windjammer_runtime"), ["caps"]);
        assert!(modules_under("app::caps", "std").is_empty());
        assert!(modules_under("stdx::caps", "std").is_empty());
        assert_eq!(modules_under("std::*", "std"), ["*"]);
        assert_eq!(modules_under("rt::caps::bypass", "rt"), ["caps"]);
    }
}
