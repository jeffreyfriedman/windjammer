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
use crate::source_map::Location;
use crate::stdlib_surface::{std_functions, std_modules};
use std::collections::{HashMap, HashSet};

pub fn run(parsed: &[&Parsed], out: &mut Vec<Diagnostic>) {
    for p in parsed {
        let aliases = std_imports(&p.program.items);
        let six = SourceIndex::new(p.file.clone(), &p.text);
        let mut v = Calls {
            aliases,
            bind: Bindings::collect(&p.program.items),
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

/// The names a `use` path binds, one entry per name: `use std::{fs, io}` is `std::fs` and `std::io`, `use std::fs::{read}`
/// is `std::fs::read`. The parser keeps a braced import as one segment (`["std::{fs, io}"]`); the alias is the one `as` names.
fn use_leaves(path: &[String], alias: &Option<String>) -> Vec<(Vec<String>, Option<String>)> {
    let full = path.join("::");
    match full.split_once("::{").and_then(|(pre, body)| Some((pre, body.strip_suffix('}')?))) {
        Some((pre, body)) => body
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(|n| (pre.split("::").chain([n]).map(str::to_string).collect(), None))
            .collect(),
        None => vec![(full.split("::").map(str::to_string).collect(), alias.clone())],
    }
}

/// What the `use` declarations of a file bind to std: every spelling the path check follows, resolved from the declared
/// import, never guessed from a name.
#[derive(Default)]
struct Bindings {
    /// Names that stand for the std root: `use std as x` binds `x`.
    roots: HashSet<String>,
    /// `use std::os::unix` -> `unix` (or its alias), mapped to the path it names (`["os", "unix"]`): every `use std::..`
    /// that names a single module or item, so a path written through the name (`unix::fs::symlink`) is judged in full.
    paths: HashMap<String, Vec<String>>,
    /// `use std::*` (or through a root alias): the std modules are in scope by their bare names.
    glob: bool,
    /// Modules the file declares itself: they win over a glob import.
    local_mods: HashSet<String>,
}

impl Bindings {
    fn collect(items: &[Item<'_>]) -> Bindings {
        let mut b = Bindings::default();
        // twice: a root alias can be declared after a `use` that goes through it
        for _ in 0..2 {
            b.items(items);
        }
        b
    }

    fn items(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Use { path, alias, .. } => self.add(path, alias),
                Item::Mod { name, items, .. } => {
                    self.local_mods.insert(name.clone());
                    self.items(items);
                }
                _ => {}
            }
        }
    }

    /// `segs` with a root alias replaced by `std`.
    fn rooted(&self, mut segs: Vec<String>) -> Vec<String> {
        if segs.first().is_some_and(|h| self.roots.contains(h)) {
            segs[0] = "std".to_string();
        }
        segs
    }

    /// The std-rooted paths one `use` binds (`rooted`, only those under `std`).
    fn std_leaves(&self, path: &[String], alias: &Option<String>) -> Vec<(Vec<String>, Option<String>)> {
        use_leaves(path, alias).into_iter().map(|(s, a)| (self.rooted(s), a)).filter(|(s, _)| s.first().is_some_and(|h| h == "std")).collect()
    }

    fn add(&mut self, path: &[String], alias: &Option<String>) {
        for (segs, alias) in self.std_leaves(path, alias) {
            match segs.as_slice() {
                [_] => {
                    if let Some(a) = alias {
                        self.roots.insert(a);
                    }
                }
                [_, last] if last == "*" => self.glob = true,
                [_, rest @ ..] if rest.last().is_some_and(|l| l != "*") => {
                    let name = alias.unwrap_or_else(|| rest[rest.len() - 1].clone());
                    self.paths.insert(name, rest.to_vec());
                }
                _ => {}
            }
        }
    }
}

struct Calls<'a, 'o> {
    aliases: HashMap<String, String>,
    /// Every spelling of std the file's `use` declarations bind (`Bindings`).
    bind: Bindings,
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
                Item::Use { path, alias, location, .. } => {
                    // the parser keeps a braced import as one segment: `["std::fs::{read, Metadata}"]`
                    for (segs, _) in self.bind.std_leaves(path, alias) {
                        let full = segs.join("::");
                        let Some((module, last)) = full.strip_prefix("std::").and_then(|r| r.split_once("::")) else { continue };
                        if last.contains("::") || !judged_import_module(module) {
                            self.refused_import(&full, location);
                            continue;
                        }
                        for name in imported_names(last) {
                            if name == "self" || std_functions::item_exists(module, name) != Some(false) {
                                continue;
                            }
                            self.missing_import(module, name, location);
                        }
                    }
                }
                Item::Mod { items, .. } => self.imports(items),
                _ => {}
            }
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
        let Some((head, tail)) = name.split_once("::") else { return };
        let tail_segs = tail.split("::").map(str::to_string);
        let full: Vec<String> = if head == "std" {
            tail_segs.collect()
        } else if self.shadowed.contains(head) {
            return;
        } else if self.bind.roots.contains(head) {
            // `use std as x`: `x::fs::File::open`
            tail_segs.collect()
        } else if let Some(pre) = self.bind.paths.get(head) {
            pre.iter().cloned().chain(tail_segs).collect()
        } else if self.bind.glob && std_modules::exists(head) && !self.bind.local_mods.contains(head) {
            // `use std::*`: `fs::File::open`
            std::iter::once(head.to_string()).chain(tail_segs).collect()
        } else {
            return;
        };
        let segs: Vec<&str> = full.iter().map(String::as_str).collect();
        if segs.len() == 2 && std_functions::module(segs[0]).is_some() {
            return;
        }
        if std_path_refused(&segs) {
            let word = segs[1];
            self.undeclared_path(&segs, word, loc);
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
                Item::Mod { items, .. } => self.items(items),
                Item::Const { value, .. } | Item::Static { value, .. } => walk_expr(self, value),
                _ => {}
            }
        }
    }

    fn function(&mut self, f: &FunctionDecl<'_>) {
        self.shadowed = f.parameters.iter().map(|p| p.name.clone()).collect();
        walk_block(self, &f.body);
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
            self.bind.add(path, alias);
            for (segs, _) in self.bind.std_leaves(path, alias) {
                let full = segs.join("::");
                if full.starts_with("std::") {
                    self.refused_import(&full, location);
                }
            }
        }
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
    use super::{std_path_refused, use_leaves};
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
            if !ty.starts_with(|c: char| c.is_ascii_uppercase()) {
                continue;
            }
            let declared = std_functions::modules().any(|m| std_modules::declares_type(m, ty) || std_functions::items(m).is_some_and(|i| i.contains(&ty)));
            assert!(declared, "{row}: no std module declares `{ty}` (std_modules::TYPES)");
        }
    }

    #[test]
    fn use_trees_are_expanded_to_the_names_they_bind() {
        let leaves = |p: &[&str], a: Option<&str>| {
            let p: Vec<String> = p.iter().map(|s| s.to_string()).collect();
            use_leaves(&p, &a.map(str::to_string)).into_iter().map(|(s, a)| (s.join("::"), a)).collect::<Vec<_>>()
        };
        assert_eq!(leaves(&["std::{fs, io}"], None), [("std::fs".to_string(), None), ("std::io".to_string(), None)]);
        assert_eq!(leaves(&["std::fs::{read, Metadata}"], None), [("std::fs::read".to_string(), None), ("std::fs::Metadata".to_string(), None)]);
        assert_eq!(leaves(&["std"], Some("x")), [("std".to_string(), Some("x".to_string()))]);
        assert_eq!(leaves(&["std", "*"], None), [("std::*".to_string(), None)]);
    }
}
