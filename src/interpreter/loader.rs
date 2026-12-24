//! Module loader: resolves `use`/`mod` to files so multi-file projects run unchanged.
//!
//! Resolution mirrors the compiler's flat layout: module `a` is `a.wj` or `a/mod.wj`,
//! looked up next to the importing file, then in the project root (and its `src/`).

use super::engine::*;
use super::error::{ErrorKind, RuntimeError};
use crate::parser::Program;
use std::path::{Path, PathBuf};

/// Parse `source`. The returned `Program` owns its arenas (the parser can be dropped).
pub fn parse_source(source: &str, file: &str) -> Result<Program<'static>, String> {
    parse_source_renaming(source, file, &std::collections::HashMap::new())
}

/// [`parse_source`] with identifiers renamed token by token (`renames`: old -> new). Used to give
/// same-name private types of different modules distinct names, since the interpreter keys types by name.
pub fn parse_source_renaming(
    source: &str,
    file: &str,
    renames: &std::collections::HashMap<String, String>,
) -> Result<Program<'static>, String> {
    let mut lex = crate::lexer::Lexer::new(source);
    let mut tokens = lex.tokenize_with_locations();
    if !renames.is_empty() {
        for t in tokens.iter_mut() {
            if let crate::lexer::Token::Ident(n) = &t.token {
                if let Some(new) = renames.get(n) {
                    t.token = crate::lexer::Token::Ident(new.clone());
                }
            }
        }
    }
    let program =
        crate::parser::Parser::new_with_source(tokens, file.to_string(), source.to_string())
            .parse()?;
    // `std::arena` (ADR-0025): same feature gate and escape check as the compiler.
    crate::analyzer::arena_escape::gate(&program)?;
    crate::analyzer::task_structure::gate(&program)?;
    crate::analyzer::for_in_mutation::gate(&program)?;
    super::compiled_facts::note_parsed(file, source, renames);
    Ok(program)
}

/// The files of the program whose entry is `entry` (entry first), with their module paths.
pub fn program_files(
    entry: &Path,
    share: Option<&super::parse_share::ParseShare>,
) -> Result<Vec<super::project::LoadedFile>, RuntimeError> {
    use crate::module_system::project;
    let project_root = project::find_manifest_dir(entry);
    if !project::is_crate_root_entry(entry) {
        return super::project::script_sources(entry, share);
    }
    let root = project::source_root_for(entry, project_root.as_deref());
    let files = crate::module_system::sources::program_sources(&root, entry).map_err(|e| {
        RuntimeError::new(
            ErrorKind::Semantic,
            format!("cannot read {}: {}", root.display(), e),
        )
    })?;
    super::project::parse_files(&files, share)
}

/// The program a test file runs in, and the module path of the file inside it.
///
/// A test file of a project (`wj.toml` above it, crate root `lib.wj`/`main.wj` in its source root) runs
/// against the whole project, exactly as `wj run` and the compiled `wj test` see it, so `use crate::a::P`
/// reaches sibling modules. The source root is `<project>/src` when it exists, else the project directory
/// (the same layout `module_system::project` uses). A file outside any project is a script.
pub fn test_program_files(
    file: &Path,
    share: Option<&super::parse_share::ParseShare>,
) -> Result<(Vec<super::project::LoadedFile>, Vec<String>, PathBuf), RuntimeError> {
    use crate::module_system::sources::SourceFile;
    let file = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let Some((root, entry)) = crate::module_system::sources::package_crate_root(&file) else {
        return Ok((program_files(&file, share)?, Vec::new(), file));
    };
    let mut sources =
        crate::module_system::sources::program_sources(&root, &entry).map_err(|e| {
            RuntimeError::new(
                ErrorKind::Semantic,
                format!("cannot read {}: {}", root.display(), e),
            )
        })?;
    let module_path = match sources.iter().find(|s| same_file(&s.file, &file)) {
        Some(s) => s.module_path.clone(),
        None => {
            // test sources are not modules of the program: mount the file at its path under the root
            let mut path = if file.starts_with(&root) {
                crate::resolve::module_path_from_file(&root, &file)
            } else {
                file.file_stem()
                    .map(|s| vec![s.to_string_lossy().to_string()])
                    .unwrap_or_default()
            };
            if path.is_empty() || sources.iter().any(|s| s.module_path == path) {
                path = vec![file
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()];
            }
            sources.push(SourceFile {
                module_path: path.clone(),
                file: file.clone(),
            });
            path
        }
    };
    Ok((
        super::project::parse_files(&sources, share)?,
        module_path,
        entry,
    ))
}

/// The library name the package of `entry` is imported by (`module_system::project::own_lib_name`).
fn own_crate_of(entry: &Path) -> Option<String> {
    crate::module_system::project::find_manifest_dir(entry)
        .and_then(|root| crate::module_system::project::own_lib_name(&root))
}

/// A script of a package (an example, a tool: any entry that is not the package's own crate root) names the package
/// by its library name (`use my_pkg::f`), exactly as the package's tests do. The package's library is mounted under
/// that name, like a dependency. The package is the one whose `wj.toml` is nearest above the script, wherever the
/// script lives; a package without a `lib.wj` has no library to name. The library is mounted only when a file of the
/// script imports the package by name, so a script that never names it never parses the package's sources. In the
/// flat layout (no `src/`) the project's `examples/` folder is not part of the library.
fn mount_own_library(
    entry: &Path,
    scripts: &[super::project::LoadedFile],
    externals: &mut Vec<(String, Vec<super::project::LoadedFile>)>,
    own: Option<&str>,
) -> Result<(), RuntimeError> {
    use crate::module_system::{project, sources};
    let Some(name) = own else { return Ok(()) };
    if project::is_crate_root_entry(entry)
        || externals.iter().any(|(n, _)| n == name)
        || !scripts
            .iter()
            .any(|f| imports_crate(&f.program.items, name))
    {
        return Ok(());
    }
    let Some((root, lib)) = sources::package_crate_root(entry)
        .filter(|(_, lib)| lib.file_name().is_some_and(|n| n == "lib.wj"))
    else {
        return Ok(());
    };
    let mut files = sources::program_sources(&root, &lib).map_err(|e| {
        RuntimeError::new(
            ErrorKind::Semantic,
            format!("cannot read {}: {}", root.display(), e),
        )
    })?;
    if project::find_manifest_dir(entry).is_some_and(|p| same_file(&p, &root)) {
        let examples = root.join("examples");
        files.retain(|f| !f.file.starts_with(&examples));
    }
    externals.push((name.to_string(), super::project::parse_files(&files, None)?));
    Ok(())
}

/// Whether any `use` in `items` (nested modules included) starts at the crate named `name`. Each `use` is expanded
/// into one path per name it binds (`resolve::expand_use`, the resolver's own reading), because the parser keeps a
/// brace group in one segment: `use pkg::{a, b}` is `["pkg::{a, b}"]`.
fn imports_crate(items: &[crate::parser::Item<'_>], name: &str) -> bool {
    use crate::parser::Item;
    items.iter().any(|item| match item {
        Item::Use {
            path,
            alias,
            is_pub,
            ..
        } => crate::resolve::expand_use(path, alias, *is_pub, &None)
            .iter()
            .any(|decl| decl.segments.first().is_some_and(|s| s == name)),
        Item::Mod { items, .. } => imports_crate(items, name),
        _ => false,
    })
}

fn same_file(a: &Path, b: &Path) -> bool {
    a.canonicalize()
        .ok()
        .zip(b.canonicalize().ok())
        .is_some_and(|(x, y)| x == y)
}

impl Interpreter {
    /// Load a program the way `wj run` sees it: a `main.wj` (or declared binary) owns its source tree and
    /// every module in it is loaded (like the compiled build); a loose script loads what it `use`s.
    /// Names are bound by the compiler's resolver either way (`project.rs`).
    pub fn load_program_at(&mut self, entry: &Path) -> Result<(), RuntimeError> {
        let files = program_files(entry, None)?;
        let mut deps = super::deps::dependency_sources(entry, false, &files, None)?;
        self.own_crate = own_crate_of(entry);
        mount_own_library(
            entry,
            &files,
            &mut deps.windjammer,
            self.own_crate.as_deref(),
        )?;
        self.load_sources_in(files, deps.windjammer, deps.rust, &deps.packages)
    }

    /// Load the program a test file runs in (see [`test_program_files`]); returns the file's module path.
    pub fn load_test_program(&mut self, file: &Path) -> Result<Vec<String>, RuntimeError> {
        let (files, module_path, entry) = test_program_files(file, self.parse_share.as_deref())?;
        let deps =
            super::deps::dependency_sources(&entry, true, &files, self.parse_share.as_deref())?;
        self.own_crate = own_crate_of(&entry);
        self.load_sources_in(files, deps.windjammer, deps.rust, &deps.packages)?;
        Ok(module_path)
    }

    fn module_search_dirs(&self, from: usize) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let f = &self.modules[from].file;
        if let Some(d) = f.parent() {
            dirs.push(d.to_path_buf());
        }
        let root = self.modules[0]
            .file
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        dirs.push(root.clone());
        dirs.push(root.join("src"));
        if let Some(p) = root.parent() {
            dirs.push(p.join("src"));
        }
        dirs.dedup();
        dirs
    }

    fn find_module_file(&self, from: usize, name: &str) -> Option<PathBuf> {
        for d in self.module_search_dirs(from) {
            let a = d.join(format!("{}.wj", name));
            if a.is_file() {
                return Some(a);
            }
            let b = d.join(name).join("mod.wj");
            if b.is_file() {
                return Some(b);
            }
        }
        None
    }

    /// Load (or fetch the cached) child module `name` of `from`.
    pub(crate) fn load_child_module(
        &mut self,
        from: usize,
        name: &str,
    ) -> Result<Option<usize>, RuntimeError> {
        if let Some(&m) = self.modules[from].children.get(name) {
            return Ok(Some(m));
        }
        if self.project_loading || self.missing_modules.contains(&(from, name.to_string())) {
            // whole-program loads know every file up front (module_system::sources)
            return Ok(None);
        }
        let Some(file) = self.find_module_file(from, name) else {
            self.missing_modules.insert((from, name.to_string()));
            return Ok(None);
        };
        let canon = file.canonicalize().unwrap_or(file.clone());
        for (i, m) in self.modules.iter().enumerate() {
            if m.file.canonicalize().unwrap_or(m.file.clone()) == canon && i != 0 {
                return Ok(Some(i));
            }
        }
        let src = std::fs::read_to_string(&file).map_err(|e| {
            RuntimeError::new(
                ErrorKind::Semantic,
                format!("cannot read {}: {}", file.display(), e),
            )
        })?;
        let program = parse_source(&src, &file.to_string_lossy()).map_err(|e| {
            RuntimeError::new(
                ErrorKind::Semantic,
                format!("parse error in {}: {}", file.display(), e),
            )
        })?;
        let prog = self.retain_program(program);
        let id = self.new_module(name, file, Some(from));
        self.modules[from].children.insert(name.to_string(), id);
        self.programs.insert(id, prog);
        self.register_items(id, &prog.items)?;
        Ok(Some(id))
    }

    /// Resolve one `use` declaration into the module's import table.
    pub(crate) fn register_use(
        &mut self,
        module: usize,
        path: &[String],
        alias: Option<&str>,
    ) -> Result<(), RuntimeError> {
        if self.project_loading {
            // bound later, all at once, by the shared resolver (project.rs)
            return Ok(());
        }
        // Braced imports arrive as one segment "a::b::{X, Y}".
        if path.len() == 1 && path[0].contains("::{") {
            let (prefix, rest) = path[0].split_once("::{").unwrap();
            let names: Vec<&str> = rest
                .trim_end_matches('}')
                .split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            let base: Vec<String> = prefix.split("::").map(|s| s.to_string()).collect();
            for n in names {
                let mut p = base.clone();
                p.push(n.to_string());
                self.register_use(module, &p, None)?;
            }
            return Ok(());
        }
        if path.is_empty() {
            return Ok(());
        }
        let mut segs: Vec<String> = path
            .iter()
            .map(|s| s.trim_start_matches("./").to_string())
            .collect();
        if segs[0] == "std" || segs[0] == "core" || segs[0] == "alloc" {
            let local = alias
                .map(|s| s.to_string())
                .unwrap_or_else(|| segs.last().unwrap().clone());
            if local != "*" {
                self.modules[module]
                    .imports
                    .insert(local, Import::Std(segs.join("::")));
            } else {
                segs.pop();
                self.modules[module].std_globs.push(segs.join("::"));
            }
            return Ok(());
        }
        // a Rust crate the crate host serves (ADR-0031) is external, as the shared resolver binds it in projects
        if self
            .crate_host
            .as_ref()
            .is_some_and(|h| h.serves_crate(&segs[0]))
        {
            let local = alias
                .map(|s| s.to_string())
                .unwrap_or_else(|| segs.last().unwrap().clone());
            self.modules[module]
                .imports
                .insert(local, Import::Std(segs.join("::")));
            return Ok(());
        }
        // Resolve the first segment to a starting module.
        let mut cur = module;
        let mut start = 0;
        match segs[0].as_str() {
            "crate" => {
                cur = 0;
                start = 1;
            }
            "self" => start = 1,
            "super" => {
                cur = self.modules[module].parent.unwrap_or(0);
                start = 1;
            }
            _ => {}
        }
        let glob = segs.last().map(|s| s == "*").unwrap_or(false);
        if glob {
            segs.pop();
        }
        let mut i = start;
        while i < segs.len() {
            let seg = segs[i].clone();
            let last = i + 1 == segs.len();
            // `use a::name::name`: when the module already defines an item called `name`, the last
            // segment is that item, not the module file `name.wj` found again by the search path.
            let item_shadows_module = last
                && !glob
                && i > start
                && (self.modules[cur].funcs.contains_key(&seg)
                    || self.modules[cur].consts.contains_key(&seg));
            // Is it a module?
            let child = if item_shadows_module {
                None
            } else if cur == 0 && i == start && !self.modules[0].children.contains_key(&seg) {
                self.load_child_module(0, &seg)?
            } else {
                self.load_child_module(cur, &seg)?
            };
            let child = match child {
                Some(c) => Some(c),
                None => match self.modules[cur].imports.get(&seg) {
                    Some(Import::Module(m)) => Some(*m),
                    _ => None,
                },
            };
            if let Some(c) = child {
                if last && !glob {
                    let local = alias.map(|s| s.to_string()).unwrap_or(seg);
                    self.modules[module]
                        .imports
                        .insert(local, Import::Module(c));
                }
                cur = c;
                if last && glob {
                    self.import_glob(module, c);
                }
            } else {
                // an item inside `cur`
                if !last {
                    // e.g. `use Enum::Variant` or type path; keep as item import of the type
                }
                if last {
                    let local = alias.map(|s| s.to_string()).unwrap_or(seg.clone());
                    if i == start && cur == module && local == seg {
                        // `use name` where `name` is neither a module nor an item here: an external crate. An item
                        // import of itself would make every `name::f` resolve back to `name` forever.
                        self.modules[module].imports.insert(local, Import::Std(seg));
                    } else {
                        self.modules[module]
                            .imports
                            .insert(local, Import::Item(cur, seg));
                    }
                }
                if !last {
                    // `use Color::Red`: import the variant name as an item path
                    let full = segs[i..].join("::");
                    let local = alias
                        .map(|s| s.to_string())
                        .unwrap_or(segs.last().unwrap().clone());
                    self.modules[module]
                        .imports
                        .insert(local, Import::Item(cur, full));
                }
                break;
            }
            i += 1;
        }
        Ok(())
    }

    fn import_glob(&mut self, into: usize, from: usize) {
        let names: Vec<String> = self.modules[from].funcs.keys().cloned().collect();
        for n in names {
            self.modules[into]
                .imports
                .entry(n.clone())
                .or_insert(Import::Item(from, n));
        }
        let consts: Vec<String> = self.modules[from].consts.keys().cloned().collect();
        for n in consts {
            self.modules[into]
                .imports
                .entry(n.clone())
                .or_insert(Import::Item(from, n));
        }
        let kids: Vec<(String, usize)> = self.modules[from]
            .children
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        for (n, m) in kids {
            self.modules[into]
                .imports
                .entry(n)
                .or_insert(Import::Module(m));
        }
    }
}

impl Interpreter {
    /// A `use` inside a function body: the rest of the running call sees the new name. The import lives in a
    /// module of its own (one per statement) that falls back to the enclosing module for everything else.
    pub(crate) fn bind_body_use(
        &mut self,
        stmt: &'static crate::parser::Statement<'static>,
        path: &'static [String],
        alias: Option<&'static str>,
    ) -> Result<(), RuntimeError> {
        let cur = self.scope.module;
        let key = (cur, stmt as *const _ as usize);
        let m = match self.body_use_modules.get(&key) {
            Some(&m) => m,
            None => {
                let (name, file, parent) = {
                    let c = &self.modules[cur];
                    (c.name.clone(), c.file.clone(), c.parent)
                };
                let m = self.new_module(&name, file, parent);
                // a snapshot of what the module binds (statics stay in the module: `fallback`)
                let (funcs, imports, children, globs) = {
                    let c = &self.modules[cur];
                    (
                        c.funcs.clone(),
                        c.imports.clone(),
                        c.children.clone(),
                        c.std_globs.clone(),
                    )
                };
                let o = &mut self.modules[m];
                (o.funcs, o.imports, o.children, o.std_globs) = (funcs, imports, children, globs);
                o.fallback = Some(cur);
                // `self::x` / `super::x` in the path mean the enclosing module's, not this overlay's
                let was_loading = std::mem::replace(&mut self.project_loading, false);
                let r = self.register_use(m, path, alias);
                self.project_loading = was_loading;
                r?;
                self.call_cache.clear();
                self.body_use_modules.insert(key, m);
                m
            }
        };
        self.scope.module = m;
        Ok(())
    }
}
