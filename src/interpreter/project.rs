//! Whole-program loading through the compiler's own module system and resolver.
//!
//! Files come from `module_system::sources` (the compiler's walker and module paths); every `use` is
//! bound by `resolve` (`DefId`s), the same resolver the compiler runs, so a name means the same thing
//! interpreted and compiled. Visibility (`pub`) is checked on the resolved definitions with Rust's rule
//! (a private item is visible in its own module and that module's descendants) and reported with
//! rustc's error code and wording.

use super::engine::*;
use super::error::{ErrorKind, RuntimeError, Span};
use crate::module_system::sources::SourceFile;
use crate::parser::{Item, Program};
use crate::resolve::{noun, Collected, Def, DefId, DefKind, Found, ResolvedProgram};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A parsed program file placed in the module tree.
pub struct LoadedFile {
    pub module_path: Vec<String>,
    pub file: PathBuf,
    pub program: &'static Program<'static>,
}

/// Separately named library roots (dependencies) loaded next to the program: `(crate name, files)`.
/// Each is mounted as a top-level module and treated as its own crate for visibility.
pub type ExternalCrates = Vec<(String, Vec<SourceFile>)>;

fn semantic_at(msg: String, loc: Option<&crate::source_map::Location>) -> RuntimeError {
    let mut e = RuntimeError::new(ErrorKind::Semantic, msg);
    e.span = loc.map(|l| Span { file: l.file.to_string_lossy().to_string(), line: l.line, column: l.column });
    e
}

/// Parse every file (parse errors name the file, like the compiler's).
/// With `share`, the parse of a file text seen before in this run is reused (`parse_share.rs`).
pub fn parse_files(files: &[SourceFile], share: Option<&super::parse_share::ParseShare>) -> Result<Vec<LoadedFile>, RuntimeError> {
    let sources: Vec<String> = files
        .iter()
        .map(|f| {
            std::fs::read_to_string(&f.file)
                .map_err(|e| RuntimeError::new(ErrorKind::Semantic, format!("cannot read {}: {}", f.file.display(), e)))
        })
        .collect::<Result<_, _>>()?;
    let parse = |f: &SourceFile, src: &str, renames: &HashMap<String, String>| -> Result<&'static Program<'static>, RuntimeError> {
        let name = f.file.to_string_lossy();
        let parsed = match share {
            Some(s) => s.parse(src, &name, renames),
            None => super::loader::parse_source_renaming(src, &name, renames).map(|p| &*Box::leak(Box::new(p))),
        };
        parsed.map_err(|e| RuntimeError::new(ErrorKind::Semantic, format!("parse error in {}: {}", f.file.display(), e)))
    };
    let mut loaded: Vec<LoadedFile> = Vec::with_capacity(files.len());
    for (f, src) in files.iter().zip(&sources) {
        let program = parse(f, src, &HashMap::new())?;
        loaded.push(LoadedFile { module_path: f.module_path.clone(), file: f.file.clone(), program });
    }
    // Types are keyed by name in the interpreter. Same-name *private* structs of different modules are
    // legal Rust; give each a distinct name inside the files that can see it, then re-parse those files.
    let renames = private_struct_renames(&loaded);
    for (i, r) in renames.iter().enumerate() {
        if !r.is_empty() {
            let program = parse(&files[i], &sources[i], r)?;
            loaded[i].program = program;
        }
    }
    Ok(loaded)
}

/// Per file: renames (`Name` -> `Name__in_<module path>`) for private structs whose name is also defined in
/// another module. A private struct is visible in its own module and that module's descendants.
fn private_struct_renames(files: &[LoadedFile]) -> Vec<HashMap<String, String>> {
    let mut defs: HashMap<&str, Vec<(usize, bool)>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        for item in &f.program.items {
            if let Item::Struct { decl, .. } = item {
                defs.entry(decl.name.as_str()).or_default().push((i, decl.is_pub));
            }
        }
    }
    let mut out: Vec<HashMap<String, String>> = vec![HashMap::new(); files.len()];
    for (name, mut places) in defs {
        // outer owners first: a deeper module's own definition overrides an ancestor's rename
        places.sort_by_key(|(i, _)| files[*i].module_path.len());
        let modules: HashSet<&Vec<String>> = places.iter().map(|(i, _)| &files[*i].module_path).collect();
        if modules.len() < 2 {
            continue;
        }
        for (owner, is_pub) in &places {
            if *is_pub {
                continue;
            }
            let base = &files[*owner].module_path;
            let tag = if base.is_empty() { "crate".to_string() } else { base.join("_") };
            let new = format!("{name}__in_{tag}");
            for (j, g) in files.iter().enumerate() {
                if g.module_path.starts_with(base) {
                    out[j].insert(name.to_string(), new.clone());
                }
            }
        }
    }
    out
}

impl crate::module_system::script_modules::Walked for LoadedFile {
    fn items(&self) -> &[Item<'_>] {
        &self.program.items
    }
}

/// Files reachable from a loose script through `use` / `mod` (a script does not own its directory): the walk
/// `wj check` covers a script by (`module_system::script_modules`).
pub fn script_sources(entry: &Path, share: Option<&super::parse_share::ParseShare>) -> Result<Vec<LoadedFile>, RuntimeError> {
    use crate::module_system::{project::script_module_roots, script_modules};
    let start = script_modules::Start { module_path: Vec::new(), roots: script_module_roots(entry) };
    let found = script_modules::walk(entry, &start, script_modules::Reach::Roots, |s| {
        parse_files(std::slice::from_ref(s), share).map(|mut one| one.pop())
    })?;
    Ok(found.into_iter().map(|(_, f)| f).collect())
}

impl Interpreter {
    /// Load a program whose files are already known (project mode) and bind it through the resolver.
    /// `rust_crates`: names of Rust-crate dependencies (calls into them are reported by the preflight).
    pub fn load_sources(
        &mut self,
        files: Vec<LoadedFile>,
        externals: Vec<(String, Vec<LoadedFile>)>,
        rust_crates: Vec<String>,
    ) -> Result<(), RuntimeError> {
        self.load_sources_in(files, externals, rust_crates, &super::deps::Packages::default())
    }

    /// [`Self::load_sources`] for a project whose dependency graph is `packages` (`deps::dependency_sources`): a call
    /// into a module no manifest of the graph declares is refused, naming the dependency chain.
    pub(crate) fn load_sources_in(
        &mut self,
        files: Vec<LoadedFile>,
        externals: Vec<(String, Vec<LoadedFile>)>,
        rust_crates: Vec<String>,
        packages: &super::deps::Packages,
    ) -> Result<(), RuntimeError> {
        let mut all: Vec<LoadedFile> = files;
        let mut crate_paths: Vec<Vec<String>> = Vec::new();
        for (name, lib) in externals {
            if all.iter().any(|f| f.module_path.first() == Some(&name)) {
                return Err(RuntimeError::new(
                    ErrorKind::Semantic,
                    format!("dependency `{}` has the same name as a module of this program", name),
                ));
            }
            self.dep_crates.insert(name.clone());
            crate_paths.push(vec![name.clone()]);
            for mut f in lib {
                f.module_path.insert(0, name.clone());
                all.push(f);
            }
        }
        *self.dep_crates = crate_paths.iter().filter_map(|p| p.first().cloned()).collect();
        let entry = &all[0];
        self.modules[0].file = entry.file.clone();
        self.modules[0].name = entry.file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let mut ids: Vec<usize> = Vec::with_capacity(all.len());
        for f in &all {
            ids.push(self.ensure_module_path(&f.module_path, &f.file));
        }
        let decl_files: Vec<(String, &[crate::parser::Item<'_>])> = all.iter().map(|f| (f.module_path.join("::"), &f.program.items[..])).collect();
        self.note_duplicate_types(&decl_files);
        self.project_loading = true;
        for (f, &m) in all.iter().zip(&ids) {
            self.programs.insert(m, f.program);
        }
        let reg: Result<(), RuntimeError> = all.iter().zip(&ids).try_for_each(|(f, &m)| self.register_items(m, &f.program.items));
        self.project_loading = false;
        reg?;
        let inputs: Vec<crate::resolve::ParsedFile<'static>> = all
            .iter()
            .map(|f| crate::resolve::ParsedFile::new(f.module_path.clone(), f.file.clone(), f.program))
            .collect();
        let dep_names: Vec<String> = crate_paths.iter().filter_map(|p| p.first().cloned()).collect();
        self.root_crate = self.own_crate.clone();
        let own = self.own_crate.clone().filter(|n| !dep_names.contains(n) && !all.iter().any(|f| f.module_path.first() == Some(n)));
        self.own_crate = own.clone();
        let script_root = all[0].module_path.is_empty() && !crate::module_system::project::is_crate_root_entry(&all[0].file);
        let resolved = crate::resolve::resolve_program_script(&inputs, &dep_names, own.as_deref(), script_root);
        self.reject_shadowed_type_names(&resolved)?;
        let module_ids = self.module_ids(&resolved.collected);
        // the privacy check `wj check` and `wj build` run (`resolve::private_uses`): imports, re-exports and calls
        if let Some(bad) = crate::resolve::private_uses(&resolved).first() {
            return Err(semantic_at(format!("{} (E0603)", bad.message(&resolved)), bad.location.as_ref()));
        }
        // ADR-0040: a module re-exports a name only through an explicit `pub use` (the check `wj check` runs, WJ0194)
        if let Some(bad) = crate::resolve::implicit_reexports(&resolved).first() {
            return Err(semantic_at(format!("{}: add `{}` to the module (WJ0194)", bad.message(&resolved), bad.line(&resolved)), bad.location.as_ref()));
        }
        self.bind_uses(&resolved, &module_ids)?;
        packages.check_calls(&resolved, &|head, full| self.knows_module(head, full, &rust_crates))?;
        // an `extern fn` runs when the host bridge provides it or the C library does (scalar signatures)
        let progs: Vec<&crate::parser::Program<'_>> = all.iter().map(|f| f.program).collect();
        let mut deferred = self.unbridged_externs.take();
        let c_sigs = super::host_bridge::extern_signatures(&progs).unwrap_or_default();
        let bridged = |name: &str| {
            self.has_host_fn(name) || self.crate_host.as_ref().is_some_and(|h| h.extern_path(name).is_some()) || c_sigs.iter().find(|s| s.name == name).is_some_and(super::c_library::callable)
        };
        let std_fn = |path: &str| self.builtins.has_function(path);
        let crate_fn = |path: &str| self.is_crate_fn(path);
        let checked = super::preflight::check(&all, &resolved, &rust_crates, &crate_fn, &bridged, &std_fn, deferred.as_mut());
        // the call raises it with its own call site and backtrace (`annotate`), not the first site the preflight saw
        self.unbridged_externs = deferred.map(|m| m.into_iter().map(|(k, e)| (k, RuntimeError { span: None, ..e })).collect());
        checked?;
        self.finish_registration()
    }

    /// Does the run provide the module `head` that the call `full` starts at: a language crate root, a mounted
    /// dependency, a Rust crate dependency or one the crate host serves, or a module of the interpreter's own std.
    fn knows_module(&self, head: &str, full: &str, rust_crates: &[String]) -> bool {
        matches!(head, "std" | "core" | "alloc" | "crate" | "self" | "super")
            || self.dep_crates.contains(head)
            || self.own_crate.as_deref() == Some(head)
            || self.root_crate.as_deref() == Some(head)
            || rust_crates.iter().any(|c| c == head)
            || self.crate_host.as_ref().is_some_and(|h| h.serves_crate(head))
            || self.is_crate_fn(full)
            || self.builtins.has_function(full)
            || self.builtins.has_module(head)
    }

    /// Module index for a module path, creating directory/file modules on the way.
    fn ensure_module_path(&mut self, path: &[String], file: &Path) -> usize {
        let mut cur = 0;
        for (i, seg) in path.iter().enumerate() {
            cur = match self.modules[cur].children.get(seg) {
                Some(&c) => c,
                None => {
                    let dir = self.modules[cur].file.parent().map(Path::to_path_buf).unwrap_or_default();
                    let placeholder = if i + 1 == path.len() { file.to_path_buf() } else { dir.join(seg).join("mod.wj") };
                    let c = self.new_module(seg, placeholder, Some(cur));
                    self.modules[cur].children.insert(seg.clone(), c);
                    c
                }
            };
        }
        if !path.is_empty() {
            self.modules[cur].file = file.to_path_buf();
        }
        cur
    }

    /// Interpreter module index of every resolver module def (matched by module path).
    fn module_ids(&self, c: &Collected<'static>) -> HashMap<DefId, usize> {
        let mut by_path: HashMap<String, usize> = HashMap::new();
        let mut stack: Vec<(usize, String)> = vec![(0, String::new())];
        while let Some((m, p)) = stack.pop() {
            for (name, &child) in &self.modules[m].children {
                let cp = if p.is_empty() { name.clone() } else { format!("{}::{}", p, name) };
                stack.push((child, cp));
            }
            by_path.insert(p, m);
        }
        c.defs
            .iter()
            .filter(|d| d.kind == DefKind::Module)
            .filter_map(|d| by_path.get(&d.path).map(|&m| (d.id, m)))
            .collect()
    }

    /// Structs and enums with a shared name are keyed by module path (`type_keys.rs`); traits are still keyed by name,
    /// so refuse (loudly) programs where that would merge two traits.
    fn reject_shadowed_type_names(&self, r: &ResolvedProgram<'static>) -> Result<(), RuntimeError> {
        let mut seen: HashMap<&str, &Def> = HashMap::new();
        for d in r.collected.defs.iter() {
            if !matches!(d.kind, DefKind::Trait) {
                continue;
            }
            if let Some(prev) = seen.get(d.name.as_str()) {
                if prev.module != d.module {
                    let m = |x: &Def| {
                        let p = r.collected.module_path_of(x.module);
                        if p.is_empty() { "crate".to_string() } else { p.to_string() }
                    };
                    let what = format!(
                        "{} `{}` is defined in two modules (`{}` and `{}`)",
                        noun(d.kind),
                        d.name,
                        m(prev),
                        m(d)
                    );
                    let (file, line, col) = d.location.as_ref().map(|l| (l.file.clone(), l.line, l.column)).unwrap_or_default();
                    let e = super::preflight::err("modules.same_name_types", what, &file, line, col);
                    return Err(e);
                }
            }
            seen.insert(&d.name, d);
        }
        Ok(())
    }

    fn import_for(&self, c: &Collected<'static>, ids: &HashMap<DefId, usize>, d: &Def) -> Option<Import> {
        match d.kind {
            DefKind::Module => ids.get(&d.id).map(|&m| Import::Module(m)),
            DefKind::Variant { owner } => {
                let e = c.defs.get(owner);
                ids.get(&e.module).map(|&m| Import::Item(m, format!("{}::{}", e.name, d.name)))
            }
            _ => ids.get(&d.module).map(|&m| Import::Item(m, d.name.clone())),
        }
    }

    fn bind_uses(&mut self, r: &ResolvedProgram<'static>, ids: &HashMap<DefId, usize>) -> Result<(), RuntimeError> {
        let c = &r.collected;
        let mut scopes: Vec<(&DefId, &crate::resolve::ModuleScope)> = c.modules.iter().collect();
        scopes.sort_by_key(|(d, _)| **d);
        for (mdef, scope) in scopes {
            let Some(&m) = ids.get(mdef) else { continue };
            for u in &scope.uses {
                let segs = &u.segments;
                let mut found: Vec<Found> = c.resolve_type_path(*mdef, segs);
                found.extend(c.lookup_path_value(*mdef, segs));
                let defs: Vec<&Def> = found.iter().filter_map(|f| match f { Found::Def(d) => Some(c.defs.get(*d)), _ => None }).collect();
                match &u.binding {
                    crate::resolve::Binding::Named(local) => {
                        // a module or type binding wins over a value of the same name (tuple-struct ctor)
                        let pick = defs.iter().find(|d| d.kind == DefKind::Module).or_else(|| defs.first());
                        let value = defs.iter().find(|d| matches!(d.kind, DefKind::Fn | DefKind::Const | DefKind::Static));
                        let imp = match (pick, value) {
                            (Some(m), Some(v)) if m.kind == DefKind::Module => match (self.import_for(c, ids, m), self.import_for(c, ids, v)) {
                                (Some(Import::Module(mi)), Some(Import::Item(im, name))) => Some(Import::Both(mi, im, name)),
                                (a, _) => a,
                            },
                            (Some(d), _) => self.import_for(c, ids, d),
                            (None, _) => None,
                        };
                        let imp = match imp {
                            Some(i) => Some(i),
                            None if pick.is_some() => None,
                            None => found.iter().find_map(|f| match f {
                                // the resolver names the first module outside the program (`crate::trace_ffi`);
                                // the binding is the whole written path (`crate::trace_ffi::frame_count`)
                                Found::External(p) if p.len() < segs.len() && segs.starts_with(p) => Some(Import::Std(self.external_path(m, segs))),
                                Found::External(p) => Some(Import::Std(self.external_path(m, p))),
                                _ => None,
                            }),
                        };
                        if let Some(imp) = imp {
                            self.modules[m].imports.insert(local.clone(), imp);
                        } else if defs.is_empty() {
                            return Err(semantic_at(format!("unresolved import `{}` (E0432)", segs.join("::")), u.location.as_ref()));
                        }
                    }
                    crate::resolve::Binding::Glob => {
                        for f in &found {
                            if let Found::External(p) = f {
                                if p.first().is_some_and(|s| s == "std" || s == "core" || s == "alloc") {
                                    self.modules[m].std_globs.push(p.join("::"));
                                }
                            }
                        }
                        for d in defs.iter().filter(|d| matches!(d.kind, DefKind::Module | DefKind::Enum)) {
                            self.bind_glob(c, ids, d, m, *mdef);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// `use target::*`: every name visible in `target` (items and its own imports); enum: its variants.
    fn bind_glob(&mut self, c: &Collected<'static>, ids: &HashMap<DefId, usize>, target: &Def, into: usize, from: DefId) {
        let mut names: Vec<String> = Vec::new();
        if target.kind == DefKind::Enum {
            for v in c.members.get(&target.id).into_iter().flatten() {
                names.push(c.defs.get(*v).name.clone());
            }
        } else if let Some(scope) = c.modules.get(&target.id) {
            names.extend(scope.items.keys().cloned());
            for u in &scope.uses {
                if let crate::resolve::Binding::Named(n) = &u.binding {
                    if u.is_pub {
                        names.push(n.clone());
                    }
                }
            }
        }
        names.sort();
        names.dedup();
        for n in names {
            let segs = [n.clone()];
            let mut found: Vec<DefId> = Vec::new();
            for f in c.lookup(target.id, &segs[0], crate::resolve::Ns::Type).into_iter().chain(c.lookup(target.id, &segs[0], crate::resolve::Ns::Value)) {
                if let Found::Def(d) = f {
                    found.push(d);
                }
            }
            if target.kind == DefKind::Enum {
                found = c.members.get(&target.id).into_iter().flatten().copied().filter(|v| c.defs.get(*v).name == n).collect();
            }
            let pick = found.iter().map(|d| c.defs.get(*d)).find(|d| c.is_visible_from(d, from) && !matches!(d.kind, DefKind::Impl));
            if let Some(d) = pick {
                if let Some(imp) = self.import_for(c, ids, d) {
                    self.modules[into].imports.entry(n).or_insert(imp);
                }
            }
        }
    }
}

