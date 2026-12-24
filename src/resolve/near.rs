//! Where a bare import starts: `use one::get`, whose first word is not `crate`, `self`, `super` or `std`.
//!
//! The compiled build takes `one` for the module beside the importing file (`a/one.wj` for `a/user.wj`), or for the
//! folder's own module when it has that name (`use a::get` in `a/user.wj`). [`place_imports`] writes such an import
//! down with its full path once the modules are known, so every lookup that follows starts at the same module.
//! [`unclear_imports`] refuses the import whose first word is also the name of another module that it could mean.

use super::collect::Collected;
use super::def::DefId;
use super::lookup::{Found, EXTERN_ROOTS};
use super::uses::{Binding, UseDecl};
use super::ResolvedProgram;
use crate::source_map::Location;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Error code of an import whose first word names two modules.
pub const UNCLEAR_IMPORT: &str = "WJ0225";

/// A bare import whose first word names two modules.
#[derive(Debug, Clone)]
pub struct UnclearImport<'r> {
    /// The first word of the import.
    pub head: String,
    /// The module beside the importing file, or the folder's own: its path from the crate root.
    near: String,
    other: Other,
    /// Where the import is written, borrowed from the resolved program (a diagnostic locates its span from this).
    pub location: &'r Option<Location>,
}

/// The second module that the word can mean.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Other {
    /// A module at the crate root.
    Root,
    /// What another import of the file binds to the word: its full path.
    Imported(String),
    /// The package of that name in `wj.toml`.
    Package,
}

impl UnclearImport<'_> {
    /// The wording that `wj check`, `wj build` and the interpreter share.
    pub fn message(&self) -> String {
        let head = &self.head;
        let other = match &self.other {
            Other::Root => format!("`crate::{head}`"),
            Other::Imported(path) => format!("`{path}`, which this file imports under that name"),
            Other::Package => format!("the package `{head}`"),
        };
        format!(
            "`{head}` names two modules here: `crate::{}` and {other}",
            self.near
        )
    }

    pub fn help(&self) -> String {
        let near = &self.near;
        match &self.other {
            Other::Root => format!("start the import with `crate::{near}` or with `crate::{}`", self.head),
            Other::Imported(path) => format!("start the import with `crate::{near}` or with `{path}`"),
            Other::Package => format!("start the import with `crate::{near}`, or rename that module to import from the package"),
        }
    }
}

impl Collected<'_> {
    /// The module that a bare import written in `module` starts at, when that is not decided by the crate root: the
    /// folder's own module for a path below it, else the module beside the file.
    fn near_module(&self, module: DefId, u: &UseDecl) -> Option<DefId> {
        let head = bare_head(u)?;
        let file = u.location.as_ref().map(|l| l.file.as_path());
        // `a/mod.wj` is the module `a` itself: what is beside the file is inside of the module
        if file.and_then(|f| f.file_stem()).is_some_and(|s| s == "mod") {
            return None;
        }
        let own = self
            .modules
            .get(&module)?
            .items
            .get(head)
            .into_iter()
            .flatten();
        if own.copied().any(|d| self.defs.get(d).in_type_ns()) {
            return None;
        }
        // from a module written inside of the file to the file's module
        let mut of_file = module;
        while let Some(parent) = self.parent_of(of_file) {
            let declared_in = self
                .defs
                .get(of_file)
                .location
                .as_ref()
                .map(|l| l.file.as_path());
            if file.is_none() || declared_in != file {
                break;
            }
            of_file = parent;
        }
        let folder = self.parent_of(of_file)?;
        let below = u.written.len() > 1 || u.binding == Binding::Glob;
        if below && folder != self.crate_root_of(module) && self.defs.get(folder).name == *head {
            return Some(folder);
        }
        self.module_in(folder, head)
    }

    /// The module `name` that `folder` declares. A package mounted at the root of the program is not one.
    fn module_in(&self, folder: DefId, name: &str) -> Option<DefId> {
        self.child_module_named(folder, name)
            .filter(|d| !self.crate_roots.contains(d))
    }

    /// The path of `def` from the root of its crate.
    fn path_in_crate(&self, def: DefId) -> String {
        let root = &self.defs.get(self.crate_root_of(def)).path;
        let path = &self.defs.get(def).path;
        match path.strip_prefix(root.as_str()) {
            Some(rest) if !root.is_empty() => rest.trim_start_matches("::").to_string(),
            _ => path.clone(),
        }
    }

    /// The import with its full path, when its first word is the module near it.
    pub fn placed(&self, module: DefId, u: &UseDecl) -> Option<Vec<String>> {
        let near = self.near_module(module, u)?;
        let path = self.path_in_crate(near);
        let start = std::iter::once("crate")
            .chain(path.split("::"))
            .map(str::to_string);
        Some(start.chain(u.segments[1..].iter().cloned()).collect())
    }

    /// The import of `module` that binds the first word of `u`, unless it starts with that word itself.
    fn imported_as(&self, module: DefId, u: &UseDecl) -> Option<&UseDecl> {
        let head = u.written.first()?;
        let uses = &self.modules.get(&module)?.uses;
        uses.iter().find(|other| {
            other.binding == Binding::Named(head.clone()) && other.written.first() != Some(head)
        })
    }

    /// Write the bare imports of every module down with the path they start at.
    pub(super) fn place_imports(&mut self) {
        let mut placed: Vec<(DefId, usize, Vec<String>)> = Vec::new();
        for (module, scope) in &self.modules {
            for (i, u) in scope.uses.iter().enumerate() {
                if let Some(path) = self.placed(*module, u) {
                    placed.push((*module, i, path));
                }
            }
        }
        for (module, i, path) in placed {
            if let Some(scope) = self.modules.get_mut(&module) {
                scope.uses[i].segments = path;
            }
        }
    }

    /// The path of what an import brings in, where that can be a module. Below a module of std and below a crate, the names
    /// are not known here.
    fn imported_module(&self, found: &Found) -> Option<String> {
        match found {
            Found::Def(d) => Some(format!("crate::{}", self.path_in_crate(*d))),
            Found::External(path) => {
                let modules_end = if EXTERN_ROOTS.contains(&path.first()?.as_str()) {
                    2
                } else {
                    1
                };
                (path.len() == modules_end).then(|| path.join("::"))
            }
        }
    }

    fn unclear_import<'u>(
        &self,
        module: DefId,
        u: &'u UseDecl,
        packages: &HashSet<String>,
    ) -> Option<UnclearImport<'u>> {
        let near = self.near_module(module, u)?;
        let head = u.written.first()?;
        let root = self.crate_root_of(module);
        let imported = self
            .imported_as(module, u)
            .map(|import| self.resolve_type_path(module, &import.segments));
        let imported = imported.unwrap_or_default();
        if imported.contains(&Found::Def(near)) {
            return None;
        }
        let other = if let Some(other) = imported.iter().find_map(|f| self.imported_module(f)) {
            Other::Imported(other)
        } else if self.module_in(root, head).is_some_and(|d| d != near) {
            Other::Root
        } else if packages.contains(head) {
            Other::Package
        } else {
            return None;
        };
        Some(UnclearImport {
            head: head.clone(),
            near: self.path_in_crate(near),
            other,
            location: &u.location,
        })
    }
}

/// Where a bare import starts: what the compiled build writes it from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportStart {
    /// A module or item of the program's own crate: its path from the crate root (`one`, `a::one`).
    Program(String),
    /// A package the program depends on: the import names it as written.
    Package,
}

/// The start of every bare import of a program that the resolver decides, by the file it is written in and the path as
/// written (`one::get`). An import that names neither the program nor one of its packages has no entry.
#[derive(Debug, Clone, Default)]
pub struct ImportStarts(HashMap<PathBuf, HashMap<String, ImportStart>>);

impl ImportStarts {
    /// The starts of the imports written in `file`, for a table whose files are named canonically ([`Self::renamed`]).
    pub fn of_file(&self, file: &Path) -> HashMap<String, ImportStart> {
        let file = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
        self.0.get(&file).cloned().unwrap_or_default()
    }

    /// The same table with each file named by `name` (a caller that compares canonical paths).
    pub fn renamed(self, name: impl Fn(&Path) -> PathBuf) -> Self {
        let mut out: HashMap<PathBuf, HashMap<String, ImportStart>> = HashMap::new();
        for (file, starts) in self.0 {
            out.entry(name(&file)).or_default().extend(starts);
        }
        Self(out)
    }
}

impl Collected<'_> {
    /// Where the bare import `u` of `module` starts: the module near the file that [`place_imports`] writes it from, else
    /// what its first word names from `module`.
    fn import_start(
        &self,
        module: DefId,
        u: &UseDecl,
        packages: &HashSet<String>,
    ) -> Option<ImportStart> {
        let head = bare_head(u)?;
        if let Some(near) = self.near_module(module, u) {
            return Some(ImportStart::Program(self.path_in_crate(near)));
        }
        let own = self.crate_root_of(module);
        let found = self.resolve_type_path(module, std::slice::from_ref(head));
        let def = found.iter().find_map(|f| match f {
            Found::Def(d) if self.crate_root_of(*d) == own && !self.crate_roots.contains(d) => {
                Some(*d)
            }
            _ => None,
        });
        match def {
            Some(d) => Some(ImportStart::Program(self.path_in_crate(d))),
            // outside the program: a package, mounted at the root of the program or not
            None if packages.contains(head)
                && found.iter().all(|f| match f {
                    Found::Def(d) => self.crate_roots.contains(d),
                    Found::External(_) => true,
                }) =>
            {
                Some(ImportStart::Package)
            }
            None => None,
        }
    }
}

/// Where every bare import of the program starts, at the top of a file or in a function body (the import writer of the
/// compiled build reads this, so it starts each import where `wj check` and the interpreter do). `packages` are the names of
/// the program's packages. A path that two imports of one file give different starts has no entry.
pub fn import_starts(r: &ResolvedProgram<'_>, packages: &HashSet<String>) -> ImportStarts {
    let c = &r.collected;
    let at_top = c
        .modules
        .iter()
        .flat_map(|(module, scope)| scope.uses.iter().map(move |u| (*module, u)));
    let in_bodies = r.body_uses.iter().map(|(module, u)| (*module, u));
    let mut out: HashMap<PathBuf, HashMap<String, Option<ImportStart>>> = HashMap::new();
    for (module, u) in at_top.chain(in_bodies) {
        let Some(file) = u.location.as_ref().map(|l| l.file.clone()) else {
            continue;
        };
        let Some(start) = c.import_start(module, u, packages) else {
            continue;
        };
        let entry = out
            .entry(file)
            .or_default()
            .entry(u.written.join("::"))
            .or_insert_with(|| Some(start.clone()));
        if entry.as_ref() != Some(&start) {
            *entry = None;
        }
    }
    let decided = out.into_iter().map(|(file, starts)| {
        (
            file,
            starts
                .into_iter()
                .filter_map(|(path, s)| Some((path, s?)))
                .collect(),
        )
    });
    ImportStarts(decided.collect())
}

/// The first word of an import that does not say where it starts.
fn bare_head(u: &UseDecl) -> Option<&String> {
    let head = u.written.first()?;
    let rooted = matches!(
        head.as_str(),
        "crate" | "self" | "super" | "std" | "core" | "alloc" | ""
    );
    (!rooted).then_some(head)
}

/// Every import, at the top of a file or in a function body, whose first word names two modules: the one near the file, and
/// one at the crate root, one that the file imports under that name, or one of `packages`.
pub fn unclear_imports<'r>(
    r: &'r ResolvedProgram<'_>,
    packages: &HashSet<String>,
) -> Vec<UnclearImport<'r>> {
    let c = &r.collected;
    let mut modules: Vec<_> = c
        .modules
        .iter()
        .map(|(module, scope)| (*module, &scope.uses))
        .collect();
    modules.sort_by_key(|(module, _)| *module);
    let at_top = modules
        .into_iter()
        .flat_map(|(module, uses)| uses.iter().map(move |u| (module, u)));
    let in_bodies = r.body_uses.iter().map(|(module, u)| (*module, u));
    at_top
        .chain(in_bodies)
        .filter_map(|(module, u)| c.unclear_import(module, u, packages))
        .collect()
}
