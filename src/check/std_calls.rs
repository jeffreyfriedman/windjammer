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

use super::front::Parsed;
use super::locate::Locator;
use super::semantic::{walk_block, walk_expr, Visitor};
use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, SourceIndex, Span};
use crate::ir::effect_facts::sinks;
use crate::parser::ast::core::{Expression, FunctionDecl, Item, Pattern, Statement};
use crate::resolve::{self, Binding, DefId, Found, Ns, UseDecl};
use crate::source_map::Location;
use crate::stdlib_surface::{std_functions, std_modules};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// `root` is the program the files belong to: it places each file in the module tree (`effects::resolver_inputs`), so a
/// path is resolved through the scopes the program declares, across its files.
pub fn run(root: &Path, parsed: &[&Parsed], out: &mut Vec<Diagnostic>) {
    let inputs = super::effects::resolver_inputs(root, parsed);
    let scopes = resolve::collect_scopes(&inputs);
    for (p, input) in parsed.iter().zip(&inputs) {
        let aliases = std_imports(&p.program.items);
        let six = SourceIndex::new(p.file.clone(), &p.text);
        let mut v = Calls {
            aliases,
            scopes: &scopes,
            module: scopes.module_at(&input.module_path).unwrap_or(scopes.root),
            blocks: Vec::new(),
            std_source: is_std_source(&p.file),
            shadowed: HashSet::new(),
            loc: Locator::new(&six),
            macro_locs: Vec::new(),
            import_edit_emitted: false,
            out: &mut *out,
        };
        v.imports(&p.program.items);
        v.items(&p.program.items);
    }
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
        // surface table (`arena`) lowers to the runtime, not to Rust's std
        None => std_modules::is_rust(module) || !std_modules::exists(module),
    }
}

/// Whether `file` is one of std's own sources (`std/process.wj`): std implements what it declares with the Rust it lowers to,
/// so its paths are not judged against its own surface.
fn is_std_source(file: &str) -> bool {
    let std_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("std");
    match (std::fs::canonicalize(file), std::fs::canonicalize(&std_dir)) {
        (Ok(f), Ok(d)) => f.starts_with(d),
        _ => false,
    }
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

/// `use std::strings` -> `strings`, `use std::strings as s` -> `s`, mapped to the module.
pub(super) fn std_imports(items: &[Item<'_>]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for item in items {
        let Item::Use { path, alias, .. } = item else { continue };
        if path.len() == 2 && path[0] == "std" && std_functions::module(&path[1]).is_some() {
            out.insert(alias.clone().unwrap_or_else(|| path[1].clone()), path[1].clone());
        }
    }
    out
}

/// How deep a chain of imports is followed (`use a as b`, `use b::c`, ..) before the path is given up as a cycle.
const MAX_IMPORT_DEPTH: u8 = 16;

struct Calls<'a, 'o> {
    aliases: HashMap<String, String>,
    /// The program's module scopes (items, `use`, aliases, globs, `pub use` re-exports, across files): a path is judged by
    /// what it resolves to through them, never by how its first segment is spelled.
    scopes: &'a resolve::Collected<'a>,
    /// The module the walk is in: the file's own module, or a `mod` declared in it.
    module: DefId,
    /// The `use` declarations of each enclosing block of the current function, innermost last: they bind names for their
    /// whole block, ahead of the module's scope.
    blocks: Vec<Vec<UseDecl>>,
    /// The file is one of std's own sources (`is_std_source`): its paths are not judged.
    std_source: bool,
    /// Names bound in the current function (parameters, `let`, closure parameters): they hide a module alias.
    shadowed: HashSet<String>,
    loc: Locator<'a>,
    macro_locs: Vec<Option<Location>>,
    /// The `use std::encoding` edit rides on the first removed-decode fix of a file.
    import_edit_emitted: bool,
    out: &'o mut Vec<Diagnostic>,
}

impl Calls<'_, '_> {
    /// `use std::<module>::<item>` (and `{a, b}` groups) at any module depth.
    fn imports(&mut self, items: &[Item<'_>]) {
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
        let written_std = segs.first().is_some_and(|h| h == "std");
        let mut out = Vec::new();
        for f in self.resolve(segs, 0) {
            let Found::External(p) = f else { continue };
            let Some(("std", target)) = p.split_first().map(|(h, t)| (h.as_str(), t)) else { continue };
            // std's members are its declared modules: a name reached through an import of the std root (`use std::*`,
            // `use std as x`) that is not one (`Vec`, `String`) is the prelude's or the program's, not a std path
            if !written_std && !target.first().is_some_and(|m| std_modules::exists(m)) {
                continue;
            }
            if !out.iter().any(|t: &Vec<String>| t.as_slice() == target) {
                out.push(target.to_vec());
            }
        }
        out
    }

    fn resolve(&self, segs: &[String], depth: u8) -> Vec<Found> {
        let Some(head) = segs.first() else { return Vec::new() };
        if head == "std" {
            return vec![Found::External(segs.to_vec())];
        }
        if depth > MAX_IMPORT_DEPTH {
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
                                inside.extend(self.scopes.lookup_path_value(d, segs));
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
        self.scopes.lookup_path_value(self.module, segs)
    }

    /// A `use` declaration (at module level or in a block), judged by the std path each name it binds resolves to.
    /// A module-level `use` gets the import table's missing-item check; a block's `use` (`in_block`) is judged as a path.
    fn judge_use(&mut self, path: &[String], alias: &Option<String>, location: &Option<Location>, in_block: bool) {
        for decl in resolve::expand_use(path, alias, false, location) {
            let glob = decl.binding == Binding::Glob;
            for target in self.std_targets(&decl.segments) {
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
        self.out.push(d.with_help(help));
    }

    /// An expression path (`std::fs::File::open`, or `fs::File::open` after `use std::fs`) checked against what std declares.
    /// A two-segment call into a module of the function table (`std::fs::read`) is judged by `check` (WJ0002) instead.
    fn path(&mut self, name: &str, loc: &Option<Location>) {
        if self.std_source {
            return;
        }
        // a path's head is in the type namespace: a local of the same name (a value) does not hide it
        let written: Vec<String> = name.split("::").map(str::to_string).collect();
        for full in self.std_targets(&written) {
            let segs: Vec<&str> = full.iter().map(String::as_str).collect();
            if segs.len() == 2 && std_functions::module(segs[0]).is_some() {
                continue;
            }
            if std_path_refused(&segs) {
                let word = segs[1];
                self.undeclared_path(&segs, word, loc);
            }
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

    fn items(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Function { decl, .. } => self.function(decl),
                Item::Impl { block, .. } => block.functions.iter().for_each(|f| self.function(f)),
                Item::Trait { decl, .. } => decl.methods.iter().filter_map(|m| m.body.as_ref()).for_each(|b| walk_block(self, b)),
                Item::Mod { name, items, .. } => self.in_module(name, |c| c.items(items)),
                Item::Const { value, .. } | Item::Static { value, .. } => walk_expr(self, value),
                _ => {}
            }
        }
    }

    fn function(&mut self, f: &FunctionDecl<'_>) {
        self.shadowed = f.parameters.iter().map(|p| p.name.clone()).collect();
        let outer = std::mem::take(&mut self.blocks);
        walk_block(self, &f.body);
        self.blocks = outer;
        self.shadowed.clear();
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

    fn check(&mut self, module: &str, func: &str, loc: &Option<Location>) {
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
                self.out.push(d.with_help(format!("`{func}` was removed from `std::test`: use `{module}::{new}`")));
                return;
            }
        }
        self.out.push(match best {
            Some((_, f)) => d.with_help(format!("a function with a similar name exists: `{module}::{f}`")),
            None => d.with_help(format!("`wj docs {module}` lists the functions of std::{module}")),
        });
    }
}

impl Visitor for Calls<'_, '_> {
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
    }

    fn block_exit(&mut self) {
        self.blocks.pop();
    }

    fn expr(&mut self, e: &Expression<'_>) {
        if let Expression::Identifier { name, location } = e {
            if name.contains("::") {
                self.path(name, location);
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
    }

    fn pattern(&mut self, p: &Pattern<'_>) {
        if let Pattern::Identifier(n) = p {
            self.shadowed.insert(n.clone());
        }
    }

    fn closure(&mut self, params: &[String]) {
        self.shadowed.extend(params.iter().cloned());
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
