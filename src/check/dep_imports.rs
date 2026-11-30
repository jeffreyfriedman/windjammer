//! WJ0006 for an import of an item a Windjammer path dependency does not declare (`use lib_a::MISSING`, where
//! `lib_a = { path = ".." }` and nothing in `lib_a` is named `MISSING`).
//!
//! Decided by declaration: the dependency's sources (the files `dep_sources` already parses for the effect pass)
//! are resolved by the resolver the program itself is resolved with, and the import's path is looked up from the
//! dependency's root with the same rule `resolve::check_imports` applies inside the program. An import is reported
//! only when that lookup finds no declaration and stops at a module whose declarations were read. Never judged: a crate `wj.toml` does not declare or that is not a
//! Windjammer source dependency (ADR-0026: a Rust crate needs no surface), a dependency with a file that does not
//! parse (the item may be in it), a path that leaves the dependency through one of its own imports (found as
//! external), and a head the program itself declares (a module of that name wins).

use super::dep_sources::DepSource;
use crate::resolve::{self, Found, Ns, ParsedFile, ResolvedProgram};

/// One import the dependency cannot satisfy.
pub struct MissingItem<'r> {
    pub decl: &'r resolve::UseDecl,
    /// The dependency's importable name (the path's head).
    pub dependency: String,
    /// The first segment the dependency does not declare, and the path up to it (`lib_a::shapes`).
    pub missing: String,
    pub within: String,
    /// Public names declared where the lookup stopped, for a "similar name" hint.
    pub candidates: Vec<String>,
}

/// Every `use` of `program` whose head is one of `deps` and whose path names nothing in that dependency.
pub fn missing_items<'r>(program: &'r ResolvedProgram<'_>, deps: &[DepSource]) -> Vec<MissingItem<'r>> {
    let mut out = Vec::new();
    for dep in deps.iter().filter(|d| d.complete && !d.files.is_empty()) {
        let uses: Vec<(resolve::DefId, &resolve::UseDecl)> = program
            .collected
            .modules
            .iter()
            .flat_map(|(m, scope)| scope.uses.iter().map(move |u| (*m, u)))
            .filter(|(_, u)| u.segments.len() > 1 && u.segments[0] == dep.name)
            // a module or type of the program named like the dependency is what the path means
            .filter(|(m, _)| !program.collected.lookup(*m, &dep.name, Ns::Type).iter().any(|f| matches!(f, Found::Def(_))))
            .collect();
        if uses.is_empty() {
            continue;
        }
        let inputs: Vec<ParsedFile<'_>> = dep.files.iter().map(|f| ParsedFile::new(f.module_path.clone(), f.file.clone(), f.program)).collect();
        let resolved = resolve::resolve_program_with_crates(&inputs, std::slice::from_ref(&dep.name));
        let c = &resolved.collected;
        // Found: a declaration, or a path that leaves the dependency through one of its own imports. A path that
        // dead-ends at a module the dependency has no file for comes back as external under the dependency's own name.
        let inside = |f: &Found| match f {
            Found::Def(_) => true,
            Found::External(path) => path.first() != Some(&dep.name),
        };
        let found = |segs: &[String]| c.resolve_type_path(c.root, segs).iter().any(inside) || c.lookup_path_value(c.root, segs).iter().any(inside);
        for (_, u) in uses {
            if found(&u.segments) {
                continue;
            }
            // the longest prefix the dependency does declare: the segment after it is the one that is missing
            let known = (1..u.segments.len()).rev().find(|n| found(&u.segments[..*n])).unwrap_or(1);
            let within = &u.segments[..known];
            // judged only where the lookup stopped at a module whose declarations were read: a source file of the
            // dependency, or a `mod name { .. }` written in one (a `mod name` without a Windjammer file is not ours to read)
            let read = dep.files.iter().any(|f| f.module_path == within) || dep.files.iter().any(|f| declares_inline_module(&f.program.items, &within[known - 1]));
            if !read {
                continue;
            }
            let mut candidates: Vec<String> = match c.resolve_type_path(c.root, within).as_slice() {
                [Found::Def(d)] => c.modules.get(d).map(|scope| scope.items.keys().cloned().collect()).unwrap_or_default(),
                _ => Vec::new(),
            };
            candidates.sort();
            out.push(MissingItem { decl: u, dependency: dep.name.clone(), missing: u.segments[known].clone(), within: within.join("::"), candidates });
        }
    }
    out.sort_by(|a, b| (a.decl.location.as_ref().map(|l| (&l.file, l.line, l.column)), &a.decl.segments).cmp(&(b.decl.location.as_ref().map(|l| (&l.file, l.line, l.column)), &b.decl.segments)));
    out
}

fn declares_inline_module(items: &[crate::parser::Item<'_>], name: &str) -> bool {
    items.iter().any(|i| matches!(i, crate::parser::Item::Mod { name: n, items, .. } if (n == name && !items.is_empty()) || declares_inline_module(items, name)))
}

impl MissingItem<'_> {
    pub fn message(&self) -> String {
        format!("unresolved import `{}`: the dependency `{}` declares no `{}`", self.decl.segments.join("::"), self.dependency, self.missing_path())
    }

    fn missing_path(&self) -> String {
        match self.within.split_once("::") {
            Some((_, inner)) => format!("{inner}::{}", self.missing),
            None => self.missing.clone(),
        }
    }

    pub fn help(&self) -> String {
        let near = self
            .candidates
            .iter()
            .map(|n| (crate::fuzzy_matcher::levenshtein_distance(&self.missing, n), n))
            .filter(|(dist, _)| *dist <= (self.missing.len() / 3).clamp(1, 3))
            .min_by_key(|(dist, n)| (*dist, (*n).clone()));
        match near {
            Some((_, n)) => format!("`{}` declares a similar name: `{n}`", self.within),
            None => format!("check the name, or declare the item in `{}` (and re-export it with `pub use` from the module the import names)", self.dependency),
        }
    }
}
