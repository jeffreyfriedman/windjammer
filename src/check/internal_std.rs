//! `WJ0006` for an internal std module (`stdlib_surface::std_modules::INTERNAL`, today `std::caps`) named anywhere: a
//! `use` of it under any spelling or alias, or a path through it (`std::caps::x()`), in the program or in any of its
//! Windjammer dependencies. Such a module is the runtime's own machinery (the capability gate); a program that could
//! reach it could switch its own grant off (ADR-0009). A dependency is judged too: whatever it runs, runs under the
//! program's grant.
//!
//! Also `WJ0006` for `use std::<name>` in the program where std has no module or Rust std item `name` (it used to be
//! accepted and left to rustc, or ignored by the interpreter).

use super::front::Parsed;
use super::locate::Locator;
use super::semantic::{walk_block, walk_expr, Visitor};
use crate::diagnostics::{Diagnostic, SourceIndex};
use crate::parser::ast::core::{Expression, FunctionDecl, Item, Statement};
use crate::source_map::Location;
use crate::stdlib_surface::std_modules;
use std::collections::HashSet;
use std::path::Path;

/// Does `text` mention an internal module by name? Only such a file can reach one (a cheap filter before parsing).
pub(super) fn mentions_internal(text: &str) -> bool {
    std_modules::INTERNAL.iter().any(|m| text.contains(m))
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
    for file in super::dep_sources::input_paths(&dir) {
        if file.extension().is_none_or(|e| e != "wj") || !seen.insert(canon(&file.display().to_string())) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        if !mentions_internal(&text) {
            continue;
        }
        let mut sink = Vec::new();
        if let Some(p) = super::front::parse(&file.display().to_string(), &text, &mut sink) {
            scan(&p, false, out);
        }
    }
}

fn canon(file: &str) -> String {
    std::fs::canonicalize(file).map(|p| p.display().to_string()).unwrap_or_else(|_| file.to_string())
}

fn scan(p: &Parsed, own: bool, out: &mut Vec<Diagnostic>) {
    let six = SourceIndex::new(p.file.clone(), &p.text);
    let mut v = Scan { loc: Locator::new(&six), own, out };
    v.items(&p.program.items);
}

struct Scan<'a, 'o> {
    loc: Locator<'a>,
    /// A file of the program (not of a dependency): unknown std modules are reported only here.
    own: bool,
    out: &'o mut Vec<Diagnostic>,
}

/// The module names a `use` path reaches directly under `head` (`std::caps::bypass` -> `caps`; `std::{fs, caps::x}` ->
/// `fs`, `caps`), when the path starts with `head`.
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

impl Scan<'_, '_> {
    fn items(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Use { path, location, .. } => self.use_path(path, location),
                Item::Function { decl, .. } => self.function(decl),
                Item::Impl { block, .. } => block.functions.iter().for_each(|f| self.function(f)),
                Item::Trait { decl, .. } => decl.methods.iter().filter_map(|m| m.body.as_ref()).for_each(|b| walk_block(self, b)),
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

    fn use_path(&mut self, path: &[String], loc: &Option<Location>) {
        let full = path.join("::");
        for head in std_modules::INTERNAL_HEADS {
            for m in modules_under(&full, head) {
                if let Some(m) = std_modules::internal_in(head, m) {
                    self.internal(head, m, None, loc);
                }
            }
        }
        if self.own {
            for m in modules_under(&full, "std") {
                let judged = m.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && m.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if judged && m != "self" && !std_modules::exists(m) {
                    self.unknown(m, loc);
                }
            }
        }
    }

    /// `written` is the `use` path or the expression path that names the module.
    fn internal(&mut self, head: &str, module: &str, written: Option<&str>, loc: &Option<Location>) {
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

impl Visitor for Scan<'_, '_> {
    fn stmt(&mut self, s: &Statement<'_>) {
        if let Statement::Use { path, location, .. } = s {
            self.use_path(path, location);
        }
    }

    fn expr(&mut self, e: &Expression<'_>) {
        // `std::caps::f(..)`, `windjammer_runtime::caps::f`: a path through an internal module, with no `use`
        if let Expression::Identifier { name, location } = e {
            let mut segs = name.trim_start_matches("::").split("::");
            if let (Some(head), Some(m)) = (segs.next(), segs.next()) {
                if let Some(m) = std_modules::internal_in(head, m) {
                    self.internal(head, m, Some(name), location);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::modules_under;

    #[test]
    fn modules_of_a_use_path() {
        assert_eq!(modules_under("std::caps", "std"), ["caps"]);
        assert_eq!(modules_under("std::caps::bypass", "std"), ["caps"]);
        assert_eq!(modules_under("std::{fs, caps::bypass}", "std"), ["fs", "caps"]);
        assert_eq!(modules_under("std::{sync::{mpsc, Arc}, fs}", "std"), ["sync", "fs"]);
        assert_eq!(modules_under("windjammer_runtime::caps", "windjammer_runtime"), ["caps"]);
        assert!(modules_under("app::caps", "std").is_empty());
        assert!(modules_under("stdx::caps", "std").is_empty());
    }
}
