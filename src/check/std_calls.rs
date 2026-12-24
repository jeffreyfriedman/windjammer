//! `WJ0002` for a call to a function a std module does not provide: `strings.index_of(..)` after `use std::strings`,
//! `strings::index_of(..)`, `std::strings::index_of(..)`. What exists is `stdlib_surface::std_functions` (every
//! engine's functions); a module the table does not cover is never judged. Only names bound by an explicit
//! `use std::<module>` (or its alias) count as the module, so a local value that happens to be called `path` or
//! `log` is not mistaken for it.
//!
//! `WJ0006` for an import of an item a std module does not declare: `use std::fs::File`. The compiled build turns
//! that import into `use windjammer_runtime::fs::File`, which rustc rejects (E0432). Judged only where both are
//! known: the module lowers to its own runtime file, and that file's exports are all in
//! `stdlib_surface::std_functions::STD_ITEMS`; so every import refused here is refused by the compiled build too.
//!
//! `WJ0006` also for any other `std::` path, written in an expression or a `use`, that names something std does not
//! declare (`std_path_refused`). The compiled build lowers such a path to Rust's own `std`, where it would reach the
//! OS without the effect analysis or the `[capabilities]` grant ever seeing it; so the path is refused in every
//! engine, before anything is generated or run (`build_gates`). What std declares is the function and item tables
//! and the effect table's rows (each of which the grant checks); a Rust module that carries no authority at all
//! (`stdlib_surface::std_modules::is_pure`, in the one std module table) stays reachable as it is.
//!
//! `WJ0002` also for a std function the interpreter runs and the compiled runtime lacks (`csv.parse_bytes`): rustc
//! rejects the call (E0425). It is an error here, and a build that compiles through Rust stops on it before generating
//! code (`build_gates::stop_compiled`); the help names a function that builds have (`std_functions::instead`).

use super::front::Parsed;
use super::locate::Locator;
use super::semantic::{walk_items, Visitor};
use crate::embedded_assets::{self, Asset};
use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, SourceIndex, Span};
use crate::ir::effect_facts::sinks;
use crate::module_system::project::{dependency_crate_names, own_lib_name};
use crate::parser::ast::core::{Expression, Item, Parameter, Pattern, Statement};
use crate::parser::EnumPatternBinding;
use crate::resolve::{self, Binding, DefId, Found, Meanings, Ns, Outside, ParsedFile, UseDecl};
use crate::source_map::Location;
use crate::stdlib_surface::{std_functions, std_modules};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The one function that stops a build and passes this check: `cli::app` is all that `std/cli.wj` declares, and the
/// builder that builds have (`cli::new`) is not known to the interpreter. This goes away with `cli::app`.
const STOPS_ONLY_BUILDS: &str = "cli::app";

/// Findings about a function that only the interpreter has, each with its `module::function`.
type InterpretedOnly = Vec<(String, Diagnostic)>;

/// `root` is the program the files belong to: it places each file in the module tree (`effects::resolver_inputs`), so a
/// path is resolved through the scopes the program declares, across its files.
pub fn run(root: &Path, parsed: &[&Parsed], out: &mut Vec<Diagnostic>) {
    let interpreted_only = walk(root, parsed, false, out);
    out.extend(interpreted_only.into_iter().filter(|(name, _)| name != STOPS_ONLY_BUILDS).map(|(_, d)| d));
}

/// The calls and imports of std functions that only the interpreter has: what stops a compiled build.
pub fn not_compiled(root: &Path, parsed: &[&Parsed]) -> Vec<Diagnostic> {
    walk(root, parsed, false, &mut Vec::new()).into_iter().map(|(_, d)| d).collect()
}

/// What the build gate stops on (`build_gates`, through `check::std_names`): every std path or call std does not
/// declare, as `run` reports it (`WJ0006`, and `WJ0002` for a function a module of the function table does not have),
/// and nothing else (`String::from_utf8`'s removal is a lint of `wj check`, not a reach past the grant).
pub fn refusals(root: &Path, parsed: &[&Parsed], out: &mut Vec<Diagnostic>) {
    walk(root, parsed, true, out);
}

/// `refusals` over every Windjammer dependency of the package at `root`: what a dependency runs, runs under the program's
/// grant, so a path std does not declare is refused there too. A file that does not parse is left to the dependency's build.
pub fn dependency_refusals(root: &Path, out: &mut Vec<Diagnostic>) {
    let Some(dir) = super::effects::manifest_path(root).and_then(|m| m.parent().map(Path::to_path_buf)) else { return };
    for (package, files) in super::dep_sources::source_files(&dir) {
        let texts: Vec<_> = files.into_iter().filter_map(|f| Some((std::fs::read_to_string(&f.file).ok()?, f))).collect();
        // every path into std names it somewhere in the package
        if !texts.iter().any(|(text, _)| text.contains("std")) {
            continue;
        }
        let parsed: Vec<(Vec<String>, Parsed)> = texts
            .into_iter()
            .filter_map(|(text, f)| Some((f.module_path, super::front::parse(&f.file.display().to_string(), &text, &mut Vec::new())?)))
            .collect();
        let inputs: Vec<_> = parsed.iter().map(|(module, p)| ParsedFile::new(module.clone(), PathBuf::from(&p.file), &p.program)).collect();
        walk_inputs(&package, &inputs, &parsed.iter().map(|(_, p)| p).collect::<Vec<_>>(), true, out);
    }
}

/// Reports what no engine has into `out`; returns what only the interpreter has.
fn walk(root: &Path, parsed: &[&Parsed], gate: bool, out: &mut Vec<Diagnostic>) -> InterpretedOnly {
    let package = super::effects::manifest_path(root).and_then(|m| m.parent().map(Path::to_path_buf));
    walk_inputs(package.as_deref().unwrap_or(root), &super::effects::resolver_inputs(root, parsed), parsed, gate, out)
}

/// `package` is the folder of the `wj.toml` the files belong to.
fn walk_inputs(package: &Path, inputs: &[ParsedFile<'_>], parsed: &[&Parsed], gate: bool, out: &mut Vec<Diagnostic>) -> InterpretedOnly {
    let mut interpreted_only = Vec::new();
    let mut crates = dependency_crate_names(package);
    crates.extend(own_lib_name(package));
    let scopes = resolve::collect_scopes(inputs);
    let meanings = Meanings::new(&scopes, &crates, outside_name);
    for (p, input) in parsed.iter().zip(inputs) {
        let aliases = std_imports(&p.program.items);
        let six = SourceIndex::new(p.file.clone(), &p.text);
        let mut v = Calls {
            aliases,
            scopes: &scopes,
            meanings: &meanings,
            crates: &crates,
            module: scopes.module_at(&input.module_path).unwrap_or(scopes.root),
            modules: Vec::new(),
            blocks: Vec::new(),
            functions: Vec::new(),
            too_deep: Cell::new(false),
            reported: HashSet::new(),
            gate,
            std_source: is_std_source(&p.text),
            shadowed: HashSet::new(),
            outer_shadowed: Vec::new(),
            loc: Locator::new(&six),
            macro_locs: Vec::new(),
            import_edit_emitted: false,
            out: &mut *out,
            interpreted_only: &mut interpreted_only,
        };
        v.imports(&p.program.items);
        walk_items(&mut v, &p.program.items);
    }
    interpreted_only
}

/// Does std declare `path`? What another crate has is not known here.
fn outside_name(path: &[String]) -> Outside {
    let Some((_, rest)) = path.split_first().filter(|(root, _)| is_std_root(root)) else { return Outside::Unknown };
    let declared = match rest {
        [] => true,
        [module] => std_modules::exists(module),
        _ => !std_path_refused(&rest.iter().map(String::as_str).collect::<Vec<_>>()),
    };
    if declared { Outside::Declared } else { Outside::Undeclared }
}

/// Whether `std::<segs>` (a path of at least a module and one name) is refused: it reaches a module that carries
/// authority, and std declares neither the name (a function or item of the module) nor the call (a row of the effect
/// table, which the grant checks). The decision is a lookup in the declared tables (`std_functions`, `std_modules::types`),
/// never a guess from how a name is spelled. A group or glob import is judged name by name by the caller.
pub fn std_path_refused(segs: &[&str]) -> bool {
    let [module, name, rest @ ..] = segs else { return false };
    if std_modules::is_pure(module) || (*name == "self" && rest.is_empty()) {
        return false;
    }
    // an effect row of this module (`fs::read_to_string`); the rows of a type (`TcpStream::connect`) belong to the module
    // that declares the type, which the match below checks
    if sinks::all_paths().any(|s| s.strip_prefix(*module).and_then(|r| r.strip_prefix("::")) == Some(*name)) {
        return false;
    }
    match std_functions::module(module) {
        Some(fns) if fns.contains(name) => false,
        Some(_) => match std_functions::items(module) {
            Some(items) => !items.contains(name),
            // a module whose items are not tabulated declares its types in `std_modules::TYPES`
            None => !std_modules::declares_type(module, name),
        },
        // a Rust module with authority std does not wrap, or no std module at all; a Windjammer-only module without a
        // surface table (`arena`) lowers to the runtime, not to Rust's std; `platform` holds the native and wasm bodies of
        // std modules, which are named through those modules
        None => (std_modules::is_rust(module) || !std_modules::exists(module) || *module == "platform") && !std_modules::declares_type(module, name),
    }
}

/// The module and the function when `target` (a path after `std`) is a function that only the interpreter has.
fn interpreted_only(target: &[String]) -> Option<(&str, &str)> {
    let [module, func] = target else { return None };
    std_functions::interpreted_only(module, func).then_some((module, func))
}

/// The heads a std path can be written under: `std`, and the crate std lowers to, whose modules are the std modules they
/// implement.
fn is_std_root(head: &str) -> bool {
    std_modules::INTERNAL_HEADS.contains(&head)
}

/// Whether `text` is one of std's own sources (`std/process.wj`): std implements what it declares with the Rust it lowers to,
/// so its paths are not judged against its own surface. Compared with the sources baked into this compiler, wherever the
/// file is: an installed `wj` has no checkout to look in.
fn is_std_source(text: &str) -> bool {
    embedded_assets::files(Asset::StdWj).iter().any(|(_, std)| *std == text.as_bytes())
}

/// The std module whose items `use std::<module>::..` imports, when this check can judge them: the module lowers to
/// `windjammer_runtime::<module>` (or `<module>_mod`), the runtime file the item table was read from.
fn judged_import_module(module: &str) -> bool {
    match crate::codegen::rust::stdlib_method_traits::classify_wj_std_import(module) {
        crate::codegen::rust::stdlib_method_traits::WjStdImportKind::Runtime { rust_stem } => {
            (rust_stem == module || rust_stem == format!("{module}_mod")) && std_functions::items(module).is_some()
        }
        _ => false,
    }
}

/// The names one `use` path imports from its last segment: `File`, `{read, Metadata}`; nothing for a glob.
fn imported_names(last: &str) -> Vec<&str> {
    match last.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
        Some(group) => group.split(',').map(str::trim).filter(|n| !n.is_empty()).collect(),
        None if last == "*" => Vec::new(),
        None => vec![last],
    }
}

/// `use std::strings` -> `strings`, `use std::strings as s` -> `s`, `use std::{fs, strings}` -> `fs` and
/// `strings`, each mapped to the module.
pub(super) fn std_imports(items: &[Item<'_>]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for item in items {
        let Item::Use { path, alias, .. } = item else { continue };
        if path.len() == 2 && path[0] == "std" && std_functions::module(&path[1]).is_some() {
            out.insert(alias.clone().unwrap_or_else(|| path[1].clone()), path[1].clone());
        }
        // the parser keeps a braced import as one segment: `["std::{fs, strings}"]`
        let full = path.join("::");
        for module in full.strip_prefix("std::").filter(|r| r.starts_with('{')).map(imported_names).unwrap_or_default() {
            if std_functions::module(module).is_some() {
                out.insert(module.to_string(), module.to_string());
            }
        }
    }
    out
}

/// How deep a chain of block imports is followed (`use a as b`, `use b::c`, ..). A path whose chain is deeper is refused
/// (`WJ0006`, "import chain too deep"): what it reaches is not known, so it is not let through.
const MAX_IMPORT_DEPTH: u8 = 16;

struct Calls<'a, 'o> {
    aliases: HashMap<String, String>,
    /// The program's module scopes (items, `use`, aliases, globs, `pub use` re-exports, across files): a path is judged by
    /// what it resolves to through them, never by how its first segment is spelled.
    scopes: &'a resolve::Collected<'a>,
    /// Everything a path can mean through them: a std path is judged also where the program has a definition of its name.
    meanings: &'a Meanings<'a, 'a>,
    /// The crates a path can start with besides std's: the package's dependencies, and its own library.
    crates: &'a HashSet<String>,
    /// The module the walk is in: the file's own module, or a `mod` declared in it.
    module: DefId,
    /// The modules `walk_items` is inside of, outermost first (`module_enter`).
    modules: Vec<DefId>,
    /// The `use` declarations of each enclosing block of the current function, innermost last: they bind names for their
    /// whole block, ahead of the module's scope.
    blocks: Vec<Vec<UseDecl>>,
    /// The enclosing function's `shadowed` and `blocks`, saved while a function is walked (`function_enter`).
    functions: Vec<(HashSet<String>, Vec<Vec<UseDecl>>)>,
    /// Set by `resolve` when a chain of block imports is deeper than `MAX_IMPORT_DEPTH`.
    too_deep: Cell<bool>,
    /// The refusals already reported (message, located start): a path is judged once per place it is written, however
    /// many of its nodes the walk visits (`std.fs.File.open` is a field access inside a method call).
    reported: HashSet<(String, Option<(String, usize)>)>,
    /// Report only what the build gate stops on (`refusals`).
    gate: bool,
    /// The file is one of std's own sources (`is_std_source`): its paths are not judged.
    std_source: bool,
    /// Names bound here in the current function (parameters, `let`, closure parameters): they hide a module alias.
    shadowed: HashSet<String>,
    /// `shadowed` outside each enclosing block, closure, arm and loop (`bindings_enter`): what a scope binds ends with it.
    outer_shadowed: Vec<HashSet<String>>,
    loc: Locator<'a>,
    macro_locs: Vec<Option<Location>>,
    /// The `use std::encoding` edit rides on the first removed-decode fix of a file.
    import_edit_emitted: bool,
    out: &'o mut Vec<Diagnostic>,
    interpreted_only: &'o mut InterpretedOnly,
}

impl Calls<'_, '_> {
    /// `use std::<module>::<item>` (and `{a, b}` groups) at any module depth.
    fn imports(&mut self, items: &[Item<'_>]) {
        // judged ahead of the walk: a module's `use` binds its names in the whole module
        for item in items {
            match item {
                Item::Use { path, alias, location, .. } => self.judge_use(path, alias, location, false),
                Item::Mod { name, items, .. } => self.in_module(name, |c| c.imports(items)),
                _ => {}
            }
        }
    }

    /// Run `f` inside the module `name` declared in the current one (in the current one's scope if the resolver has no
    /// such module, so its paths are still judged).
    fn in_module(&mut self, name: &str, f: impl FnOnce(&mut Self)) {
        let child = self.scopes.child_module_named(self.module, name).unwrap_or(self.module);
        let outer = std::mem::replace(&mut self.module, child);
        f(self);
        self.module = outer;
    }

    /// Every std path (the segments after `std`) the path `segs`, written here, resolves to: through the enclosing blocks'
    /// `use` declarations, innermost first, then through the module's scope, which follows imports, aliases, globs and
    /// `pub use` re-exports across the program's modules and files (`resolve::Collected`). A written `std` is the std root.
    fn std_targets(&self, segs: &[String]) -> Vec<Vec<String>> {
        let written_std = segs.first().is_some_and(|h| is_std_root(h));
        let mut out = Vec::new();
        for f in self.resolve(segs, 0) {
            let Found::External(p) = f else { continue };
            let Some(target) = p.split_first().filter(|(h, _)| is_std_root(h)).map(|(_, t)| t) else { continue };
            // std's members are its declared modules: a name reached through an import of the std root (`use std::*`,
            // `use std as x`) that is not one (`Vec`, `String`) is the prelude's or the program's, not a std path
            if !written_std && !target.first().is_some_and(|m| std_modules::exists(m)) {
                continue;
            }
            let judged = if written_std { Some(target.to_vec()) } else { self.through_glob(target) };
            if let Some(t) = judged.filter(|t| !out.contains(t)) {
                out.push(t);
            }
        }
        out
    }

    /// The std path to judge where a path that is not written from the std root resolved to `target`. A glob import of a
    /// std module (`use std::http::*`) makes every name not bound otherwise resolve through it (`HashMap::new`, `helper::go`
    /// and `json::parse` as `std::http::json::parse`), whether or not the module has it. A name the module does not declare
    /// is what the language, the manifest or another glob says it is; with none of them it stays a path into the module, and
    /// is refused.
    fn through_glob(&self, target: &[String]) -> Option<Vec<String>> {
        let refused = |path: &[String]| std_path_refused(&path.iter().map(String::as_str).collect::<Vec<_>>());
        let Some((_, rest @ [head, ..])) = target.split_first().filter(|_| refused(target)) else { return Some(target.to_vec()) };
        if self.crates.contains(head) || resolve::is_prelude_type(head) {
            return None;
        }
        if std_modules::exists(head) {
            return Some(rest.to_vec());
        }
        let mut globs = self.meanings.outside_globs(self.module);
        for u in self.blocks.iter().flatten().filter(|u| u.binding == Binding::Glob) {
            globs.extend(self.resolve(&u.segments, 0).into_iter().filter_map(|f| match f {
                Found::External(p) => Some(p),
                Found::Def(_) => None,
            }));
        }
        for glob in &globs {
            match glob.split_first() {
                // (`use helper::*` next to `use std::http::*` is `std::http::helper` to the resolver)
                Some((root, module)) if is_std_root(root) && !module.get(1).is_some_and(|m| self.crates.contains(m)) => {
                    let full = [module, rest].concat();
                    if !module.is_empty() && !refused(&full) {
                        return Some(full);
                    }
                }
                // a crate's glob: its names are not known here, and what is generated for a std module's glob brings in
                // only what the runtime module exports
                _ => return None,
            }
        }
        Some(target.to_vec())
    }

    /// `std_targets`, refusing the path when what it reaches cannot be known (an import chain past `MAX_IMPORT_DEPTH`).
    fn judged_targets(&mut self, segs: &[String], loc: &Option<Location>) -> Vec<Vec<String>> {
        self.too_deep.set(false);
        let targets = self.std_targets(segs);
        if self.too_deep.replace(false) && !self.std_source {
            let written = segs.join("::");
            let head = segs.first().cloned().unwrap_or_default();
            let mut d = Diagnostic::error(
                "WJ0006",
                format!("unresolved path `{written}`: import chain too deep (more than {MAX_IMPORT_DEPTH} `use` hops), so what it reaches is not known"),
            );
            if let Some(sp) = self.loc.word(loc, &head).or_else(|| self.loc.first_use(&head)) {
                d = d.at(sp.with_label("import chain too deep".to_string()));
            }
            self.report(d.with_help("import the module by its own path (`use std::<module>`): a path must be resolvable to be checked against what std declares"));
        }
        targets
    }

    /// Push `d` unless the same refusal was already reported at the same place.
    fn report(&mut self, d: Diagnostic) {
        let at = d.primary_span.as_ref().map(|s| (s.file.clone(), s.byte_start));
        if self.reported.insert((d.message.clone(), at)) {
            self.out.push(d);
        }
    }

    fn resolve(&self, segs: &[String], depth: u8) -> Vec<Found> {
        let Some(head) = segs.first() else { return Vec::new() };
        if is_std_root(head) {
            return vec![Found::External(segs.to_vec())];
        }
        if depth > MAX_IMPORT_DEPTH {
            self.too_deep.set(true);
            return Vec::new();
        }
        for block in self.blocks.iter().rev() {
            // a name the block imports: `use std::fs` (or `as`), then `fs::File::open`
            let named: Vec<&UseDecl> = block.iter().filter(|u| u.binding == Binding::Named(head.clone())).collect();
            if !named.is_empty() {
                return named.iter().flat_map(|u| self.resolve(&[u.segments.as_slice(), &segs[1..]].concat(), depth + 1)).collect();
            }
            // a name a glob of the block brings in: a program module's member wins over std's
            let (mut inside, mut external) = (Vec::new(), None);
            for u in block.iter().filter(|u| u.binding == Binding::Glob) {
                for target in self.resolve(&u.segments, depth + 1) {
                    match target {
                        Found::Def(d) => {
                            if !self.scopes.lookup(d, head, Ns::Type).is_empty() || !self.scopes.lookup(d, head, Ns::Value).is_empty() {
                                inside.extend(self.every_meaning(d, segs));
                            }
                        }
                        Found::External(p) => external = Some(p),
                    }
                }
            }
            if !inside.is_empty() {
                return inside;
            }
            if let Some(p) = external {
                return vec![Found::External([p.as_slice(), segs].concat())];
            }
        }
        self.every_meaning(self.module, segs)
    }

    fn every_meaning(&self, module: DefId, segs: &[String]) -> Vec<Found> {
        self.meanings.of_path(module, segs).unwrap_or_else(|| {
            self.too_deep.set(true);
            Vec::new()
        })
    }

    /// A `use` declaration (at module level or in a block), judged by the std path each name it binds resolves to.
    /// A module-level `use` gets the import table's missing-item check; a block's `use` (`in_block`) is judged as a path.
    fn judge_use(&mut self, path: &[String], alias: &Option<String>, location: &Option<Location>, in_block: bool) {
        for decl in resolve::expand_use(path, alias, false, location) {
            let glob = decl.binding == Binding::Glob;
            for target in self.judged_targets(&decl.segments, location) {
                if let Some((module, func)) = interpreted_only(&target) {
                    self.not_compiled(module, func, location);
                }
                self.judge_import(&target, glob, location, in_block);
            }
        }
    }

    /// `use std::<target>` (`::*` with `glob`): an item the import table judges, else a path `std_path_refused` judges.
    fn judge_import(&mut self, target: &[String], glob: bool, location: &Option<Location>, in_block: bool) {
        let mut full = std::iter::once("std").chain(target.iter().map(String::as_str)).collect::<Vec<_>>().join("::");
        if glob {
            full.push_str("::*");
        }
        if in_block {
            self.refused_import(&full, location);
            return;
        }
        let Some((module, last)) = full.strip_prefix("std::").and_then(|r| r.split_once("::")) else { return };
        if last.contains("::") || !judged_import_module(module) {
            self.refused_import(&full, location);
            return;
        }
        for name in imported_names(last) {
            if name == "self" || std_functions::item_exists(module, name) != Some(false) {
                continue;
            }
            self.missing_import(module, name, location);
        }
    }

    /// A `use std::..` the import table does not judge: refused when it names a path std does not declare (each name of a
    /// group, and the module of a glob).
    fn refused_import(&mut self, full: &str, loc: &Option<Location>) {
        if self.std_source {
            return;
        }
        let Some(rest) = full.strip_prefix("std::") else { return };
        let (prefix, names): (&str, Vec<&str>) = match rest.rsplit_once("::") {
            Some((pre, last)) => match last.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
                Some(group) => (pre, group.split(',').map(str::trim).filter(|n| !n.is_empty()).collect()),
                None if last == "*" => match pre.rsplit_once("::") {
                    Some((pp, m)) => (pp, vec![m]),
                    None => {
                        // `use std::io::*`: the names it binds are written bare, where no path says where they come from
                        if std_modules::is_rust(pre) && !std_modules::is_pure(pre) && std_functions::module(pre).is_none() {
                            self.undeclared_path(&[pre, "*"], pre, loc);
                        }
                        return;
                    }
                },
                None => (pre, vec![last]),
            },
            None => return, // `use std::io`: a module, judged where its names are written
        };
        if !std_modules::exists(prefix.split("::").next().unwrap_or(prefix)) {
            return; // `use std::nosuch::x`: `internal_std` reports the module
        }
        for name in names {
            let path = format!("{prefix}::{name}");
            let segs: Vec<&str> = path.split("::").collect();
            if std_path_refused(&segs) {
                self.undeclared_path(&segs, name, loc);
            }
        }
    }

    /// `WJ0006` for the std path `segs` (`["fs", "File", "open"]`) that std does not declare; `word` is the name located.
    fn undeclared_path(&mut self, segs: &[&str], word: &str, loc: &Option<Location>) {
        let module = segs[0];
        let path = segs.join("::");
        let message = match segs.get(1).copied().unwrap_or_default() {
            "*" => format!("unresolved import `std::{path}`: Windjammer std declares no module `{module}`"),
            name => format!("unresolved path `std::{path}`: `std::{module}` declares no `{name}`"),
        };
        let mut d = Diagnostic::error("WJ0006", message);
        let loc = match (loc, self.macro_locs.last()) {
            (Some(l), Some(m)) if l.file.as_os_str().is_empty() => m.clone(),
            _ => loc.clone(),
        };
        if let Some(sp) = self.loc.word(&loc, word).or_else(|| self.loc.first_use(word)) {
            d = d.at(sp.with_label(format!("not declared by std::{module}")));
        }
        let help = if !std_modules::exists(module) {
            format!("std has no module `{module}`; `wj docs` lists the std modules")
        } else if std_functions::module(module).is_some() {
            format!("only what std declares is reachable, so that the program's [capabilities] cover every call: `wj docs {module}` lists what std::{module} provides")
        } else {
            format!("only what std declares is reachable, so that the program's [capabilities] cover every call: Windjammer std does not wrap Rust's `std::{module}`")
        };
        self.report(d.with_help(help));
    }

    /// A path (`std::fs::File::open`, or `fs::File::open` after `use std::fs`), written in an expression, a type or a
    /// pattern, checked against what std declares.
    fn path(&mut self, name: &str, loc: &Option<Location>, as_type: bool) {
        let written: Vec<String> = name.split("::").map(str::to_string).collect();
        self.judge_path(&written, loc, as_type);
    }

    /// The one judgment every written std path reaches (`::` paths, dot chains, types, imports in blocks): each std path
    /// `written` resolves to is declared, or refused. A call of a function a module of the function table does not have
    /// (`std::fs::hard_link`, `fs.hard_link`) is refused as `WJ0002` "cannot find function"; any other undeclared path
    /// (a type, `std::fs::OpenOptions`, or a path through one) as `WJ0006`. Both stop the build (`refusals`).
    fn judge_path(&mut self, written: &[String], loc: &Option<Location>, as_type: bool) {
        if self.std_source {
            return;
        }
        // a path's head is in the type namespace: a local of the same name (a value) does not hide it
        for full in self.judged_targets(written, loc) {
            if let Some((module, func)) = interpreted_only(&full).filter(|_| !as_type) {
                self.not_compiled(module, func, loc);
            }
            let segs: Vec<&str> = full.iter().map(String::as_str).collect();
            if !std_path_refused(&segs) {
                continue;
            }
            match segs.as_slice() {
                [module, func]
                    if !as_type
                        && func.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                        && std_functions::module(module).is_some() =>
                {
                    self.check(module, func, loc)
                }
                _ => self.undeclared_path(&segs, segs[1], loc),
            }
        }
    }

    /// The names a dot chain is written with (`std.fs.hard_link` -> `std`, `fs`, `hard_link`), when it is rooted at a
    /// name, not at a value the function binds.
    fn dot_chain(&self, e: &Expression<'_>) -> Option<Vec<String>> {
        match e {
            Expression::Identifier { name, .. } => {
                let segs: Vec<String> = name.split("::").map(str::to_string).collect();
                let head = segs.first()?;
                (head != "self" && !self.shadowed.contains(head)).then_some(segs)
            }
            Expression::FieldAccess { object, field, .. } => {
                let mut segs = self.dot_chain(object)?;
                segs.push(field.clone());
                Some(segs)
            }
            _ => None,
        }
    }

    /// `std.fs.hard_link(..)`, `fs.hard_link(..)` after `use std::fs`, `s.fs.x` after `use std as s`: the build lowers a dot
    /// chain rooted at std or at a std module to the `::` path, so it is judged as that path. Judged only when the chain's
    /// root names std or a std module itself (not a member a glob of a std module may bring in): a value is not a path.
    fn dot_path(&mut self, chain: Vec<String>, loc: &Option<Location>) {
        if chain.len() < 2 || self.std_source {
            return;
        }
        let root = std::slice::from_ref(&chain[0]);
        // `std`, or a name bound to std (`use std as s`) or to a std module (`use std::fs`, `use std::*`)
        let rooted = self.resolve(root, 0).iter().any(|f| matches!(f, Found::External(p) if p.len() <= 2 && is_std_root(&p[0])));
        if rooted {
            self.judge_path(&chain, loc, false);
        }
    }

    fn missing_import(&mut self, module: &str, name: &str, loc: &Option<Location>) {
        let mut d = Diagnostic::error("WJ0006", format!("unresolved import `std::{module}::{name}`: `std::{module}` declares no `{name}`"));
        if let Some(sp) = self.loc.word(loc, name) {
            d = d.at(sp.with_label(format!("not an item of std::{module}")));
        }
        let items = std_functions::items(module).unwrap_or_default();
        let fns = std_functions::module(module).unwrap_or_default();
        let best = items
            .iter()
            .chain(fns)
            .map(|n| (crate::fuzzy_matcher::levenshtein_distance(name, n), *n))
            .filter(|(dist, _)| *dist <= (name.len() / 3).clamp(1, 3))
            .min();
        self.out.push(match best {
            Some((_, n)) => d.with_help(format!("an item with a similar name exists: `std::{module}::{n}`")),
            None => d.with_help(format!("`wj docs {module}` lists what std::{module} provides")),
        });
    }

    /// The std module `written` (`strings`, `s`, `std::strings`) names, if any.
    fn module_of(&self, written: &str) -> Option<String> {
        match written.strip_prefix("std::") {
            Some(m) if !m.contains("::") => std_functions::module(m).map(|_| m.to_string()),
            _ if self.shadowed.contains(written) => None,
            _ => self.aliases.get(written).cloned(),
        }
    }

    /// `String::from_utf8(b)` / `String.from_utf8(b)` / `String::from_utf8_lossy(b)`: removed with the interpreter builtins
    /// (ADR-0039, one way). The error names `encoding::utf8_decode`; the strict form also carries the machine-applicable
    /// rewrite (and the `use std::encoding` it needs, once per file).
    fn removed_decode(&mut self, method: &str, loc: &Option<Location>) {
        if self.gate {
            return;
        }
        let Some(auto) = crate::stdlib_surface::removed_names::string_decode(method) else {
            return;
        };
        if self.shadowed.contains("String") {
            return;
        }
        let mut d = Diagnostic::error(
            "WJ0002",
            format!("cannot find function `{method}` in `String`: `String::{method}` was removed"),
        );
        if let Some(sp) = self
            .loc
            .word(loc, "String")
            .or_else(|| self.loc.first_use("String"))
        {
            let text = self.loc.ix.text();
            let after = &text[sp.byte_end..];
            let sep = ["::", "."].into_iter().find(|s| {
                after
                    .strip_prefix(*s)
                    .is_some_and(|r| r.starts_with(method))
            });
            if let Some(sep) = sep {
                let end = sp.byte_end + sep.len() + method.len();
                let whole = self.loc.ix.span(sp.byte_start, end);
                d = d.at(Span {
                    label: Some("removed: use `encoding::utf8_decode`".to_string()),
                    ..whole.clone()
                });
                if auto {
                    let mut edits = vec![Edit {
                        span: Span {
                            label: None,
                            ..whole
                        },
                        replacement: crate::stdlib_surface::removed_names::UTF8_DECODE.to_string(),
                    }];
                    if !self.import_edit_emitted && !text.contains("std::encoding") {
                        let at = crate::stdlib_surface::removed_names::import_offset(text);
                        edits.push(Edit {
                            span: self.loc.ix.span(at, at),
                            replacement: "use std::encoding\n".to_string(),
                        });
                        self.import_edit_emitted = true;
                    }
                    d = d.with_fix(Fix {
                        description: "decode with `encoding.utf8_decode`".to_string(),
                        applicability: Applicability::MachineApplicable,
                        edits,
                    });
                }
            }
        }
        let help = if auto {
            "the one bytes-to-string decode is `encoding::utf8_decode(bytes) -> Result<string, string>` (`use std::encoding`); `wj fix` rewrites this call".to_string()
        } else {
            "use `encoding::utf8_decode(bytes) -> Result<string, string>` (`use std::encoding`): invalid UTF-8 is an `Err` naming the first bad byte, never replaced, so there is no lossy form".to_string()
        };
        self.out.push(d.with_help(help));
    }

    /// `std::<module>::<func>` is a function that only the interpreter has.
    fn not_compiled(&mut self, module: &str, func: &str, loc: &Option<Location>) {
        let loc = match (loc, self.macro_locs.last()) {
            (Some(l), Some(m)) if l.file.as_os_str().is_empty() => m.clone(),
            _ => loc.clone(),
        };
        let mut d = Diagnostic::error("WJ0002", format!("the compiled runtime has no `std::{module}::{func}`"));
        if let Some(sp) = self.loc.word(&loc, func).or_else(|| self.loc.first_use(func)) {
            d = d.at(sp.with_label("not in the compiled runtime".to_string()));
        }
        let help = match std_functions::instead(module, func) {
            Some(other) => format!("a program that calls it cannot be built; use `std::{other}`"),
            None => format!("a program that calls it cannot be built; `wj docs {module}` lists the functions of std::{module}"),
        };
        let at = d.primary_span.as_ref().map(|s| (s.file.clone(), s.byte_start));
        if self.reported.insert((d.message.clone(), at)) {
            self.interpreted_only.push((format!("{module}::{func}"), d.with_help(help)));
        }
    }

    fn check(&mut self, module: &str, func: &str, loc: &Option<Location>) {
        if std_functions::interpreted_only(module, func) {
            self.not_compiled(module, func, loc);
        }
        if std_functions::exists(module, func) != Some(false) {
            return;
        }
        let mut d = Diagnostic::error("WJ0002", format!("cannot find function `{func}` in `std::{module}`"));
        let loc = match (loc, self.macro_locs.last()) {
            (Some(l), Some(m)) if l.file.as_os_str().is_empty() => m.clone(),
            _ => loc.clone(),
        };
        if let Some(sp) = self.loc.word(&loc, func).or_else(|| self.loc.first_use(func)) {
            d = d.at(sp.with_label(format!("not a function of std::{module}")));
        }
        let fns = std_functions::module(module).unwrap_or_default();
        let best = fns
            .iter()
            .map(|f| (crate::fuzzy_matcher::levenshtein_distance(func, f), *f))
            .filter(|(dist, _)| *dist <= (func.len() / 3).clamp(1, 3))
            .min();
        if module == "test" {
            if let Some(new) = crate::stdlib_surface::removed_names::replacement(func) {
                if let Some(sp) = self.loc.word(&loc, func).or_else(|| self.loc.first_use(func)) {
                    d = d.with_fix(Fix {
                        description: format!("rename to `{new}`"),
                        applicability: Applicability::MachineApplicable,
                        edits: vec![Edit { span: Span { label: None, ..sp }, replacement: new.to_string() }],
                    });
                }
                self.report(d.with_help(format!("`{func}` was removed from `std::test`: use `{module}::{new}`")));
                return;
            }
        }
        self.report(match best {
            Some((_, f)) => d.with_help(format!("a function with a similar name exists: `{module}::{f}`")),
            None => d.with_help(format!("`wj docs {module}` lists the functions of std::{module}")),
        });
    }
}

impl Visitor for Calls<'_, '_> {
    fn module_enter(&mut self, name: &str) {
        let child = self.scopes.child_module_named(self.module, name).unwrap_or(self.module);
        self.modules.push(std::mem::replace(&mut self.module, child));
    }

    fn module_exit(&mut self) {
        if let Some(outer) = self.modules.pop() {
            self.module = outer;
        }
    }

    fn function_enter(&mut self, params: &[Parameter<'_>]) {
        let shadowed = params.iter().map(|p| p.name.clone()).collect();
        let outer = (std::mem::replace(&mut self.shadowed, shadowed), std::mem::take(&mut self.blocks));
        self.functions.push(outer);
    }

    fn function_exit(&mut self) {
        if let Some((shadowed, blocks)) = self.functions.pop() {
            self.shadowed = shadowed;
            self.blocks = blocks;
        }
    }

    /// A type names a std path as an expression does: `type F = std::fs::File`, `f: std::process::Command`,
    /// `let o: std::fs::OpenOptions = ..`. A bare name is judged where it is imported.
    fn type_path(&mut self, path: &str, loc: &Option<Location>) {
        if path.contains("::") {
            self.path(path, loc, true);
        }
    }

    fn stmt(&mut self, s: &Statement<'_>) {
        if let Statement::Use { path, alias, location, .. } = s {
            self.judge_use(path, alias, location, true);
        }
    }

    /// A block's `use` declarations bind their names in the whole block, and only there.
    fn block_enter(&mut self, stmts: &[&Statement<'_>]) {
        let uses = stmts
            .iter()
            .filter_map(|s| match s {
                Statement::Use { path, alias, location, .. } => Some(resolve::expand_use(path, alias, false, location)),
                _ => None,
            })
            .flatten()
            .collect();
        self.blocks.push(uses);
        self.bindings_enter();
    }

    fn block_exit(&mut self) {
        self.blocks.pop();
        self.bindings_exit();
    }

    fn bindings_enter(&mut self) {
        self.outer_shadowed.push(self.shadowed.clone());
    }

    fn bindings_exit(&mut self) {
        if let Some(outer) = self.outer_shadowed.pop() {
            self.shadowed = outer;
        }
    }

    fn expr(&mut self, e: &Expression<'_>) {
        if let Expression::Identifier { name, location } = e {
            if name.contains("::") {
                self.path(name, location, false);
            }
        }
        match e {
            Expression::Call { function: Expression::Identifier { name, location }, .. } => {
                if let Some(method) = name.strip_prefix("String::") {
                    self.removed_decode(method, location);
                }
                if let Some((head, func)) = name.rsplit_once("::") {
                    if let Some(m) = self.module_of(head) {
                        self.check(&m, func, location);
                    }
                }
            }
            Expression::MethodCall { object: Expression::Identifier { name, .. }, method, location, .. } => {
                if name == "String" {
                    self.removed_decode(method, location);
                }
                if let Some(m) = self.module_of(name) {
                    self.check(&m, method, location);
                }
            }
            _ => {}
        }
        // the dot spelling of a path: `std.fs.hard_link(..)`, `fs.hard_link(..)`, `std.process.Command.new(..)`
        match e {
            Expression::MethodCall { object, method, location, .. } => {
                if let Some(mut chain) = self.dot_chain(object) {
                    chain.push(method.clone());
                    self.dot_path(chain, location);
                }
            }
            Expression::FieldAccess { location, .. } => {
                if let Some(chain) = self.dot_chain(e) {
                    self.dot_path(chain, location);
                }
            }
            _ => {}
        }
    }

    fn pattern(&mut self, p: &Pattern<'_>) {
        match p {
            Pattern::Identifier(n) | Pattern::Ref(n) | Pattern::RefMut(n) | Pattern::MutBinding(n) => {
                self.shadowed.insert(n.clone());
            }
            Pattern::EnumVariant(_, EnumPatternBinding::Single(n)) => {
                self.shadowed.insert(n.clone());
            }
            _ => {}
        }
    }

    fn closure(&mut self, params: &[String]) {
        // `name` or `name: type`
        self.shadowed.extend(params.iter().map(|p| p.split(':').next().unwrap_or(p).trim().to_string()));
    }

    fn macro_enter(&mut self, e: &Expression<'_>) {
        self.macro_locs.push(e.location());
    }

    fn macro_exit(&mut self) {
        self.macro_locs.pop();
    }
}

#[cfg(test)]
mod path_tests {
    use super::std_path_refused;
    use crate::ir::effect_facts::sinks;
    use crate::stdlib_surface::{std_functions, std_modules};

    fn refused(path: &str) -> bool {
        std_path_refused(&path.split("::").collect::<Vec<_>>())
    }

    #[test]
    fn undeclared_paths_into_modules_with_authority_are_refused() {
        for p in ["fs::File::open", "fs::File::create", "fs::OpenOptions::new", "process::Command::new", "os::unix::fs::symlink", "io::Write", "fs::File"] {
            assert!(refused(p), "{p} accepted");
        }
    }

    #[test]
    fn declared_paths_rows_and_authority_free_modules_are_accepted() {
        for p in [
            "fs::read_to_string", "fs::Metadata", "process::run", "env::var", "io::stdin", "net::TcpStream::connect", "time::Instant::now",
            "thread::sleep", "cmp::max", "collections::HashMap::new", "vec::Vec::new", "sync::Arc::new", "fs::self", "time::SystemTime::now",
            "net::UdpSocket::bind", "time::Duration::from_millis", "time::UNIX_EPOCH",
        ] {
            assert!(!refused(p), "{p} refused");
        }
    }

    /// Modules with functions and no item table (`net`, `time`, `async`) decide from `std_modules::TYPES`, not from how a
    /// name is spelled: an uppercase name they do not declare is refused.
    #[test]
    fn a_name_a_module_does_not_declare_is_refused_whatever_its_case() {
        for p in ["net::Anything::new", "net::RawSocket::open", "time::Clock::now", "time::Whatever", "async::Executor::new", "async::Anything"] {
            assert!(refused(p), "{p} accepted");
        }
    }

    /// The effect row of a type belongs to the module that declares the type: it does not open the same type under another
    /// module.
    #[test]
    fn a_type_row_is_keyed_by_its_module() {
        for p in ["fs::TcpStream::connect", "net::Instant::now", "process::SystemTime::now", "time::TcpListener::bind", "io::UdpSocket::bind"] {
            assert!(refused(p), "{p} accepted");
        }
        assert!(!refused("net::TcpListener::bind") && !refused("time::SystemTime::now"));
    }

    #[test]
    fn self_is_judged_unless_it_is_the_last_segment() {
        assert!(!refused("fs::self") && refused("fs::self::File"));
    }

    /// Every type an effect row names is declared by a std module, so the row is reachable through the module it belongs to.
    #[test]
    fn every_type_row_is_declared_by_a_module() {
        for row in sinks::all_paths() {
            let Some((ty, _)) = row.split_once("::") else { continue };
            // a row of a module (`fs::read`), not of a type
            if std_modules::exists(ty) {
                continue;
            }
            let declared = std_functions::modules().any(|m| std_modules::declares_type(m, ty) || std_functions::items(m).is_some_and(|i| i.contains(&ty)));
            assert!(declared, "{row}: no std module declares `{ty}` (std_modules::TYPES)");
        }
    }
}
