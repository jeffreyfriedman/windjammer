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

/// Whether `std::<segs>` (a path of at least a module and one name) is refused: it reaches a module that carries
/// authority, and std declares neither the name (a function or item of the module) nor the call (a row of the effect
/// table, which the grant checks). A group or glob import is judged name by name by the caller.
pub fn std_path_refused(segs: &[&str]) -> bool {
    let [module, name, rest @ ..] = segs else { return false };
    if std_modules::is_pure(module) || *name == "self" {
        return false;
    }
    let row = |p: String| sinks::all_paths().any(|s| s == p);
    if row(format!("{module}::{name}")) || rest.first().is_some_and(|f| row(format!("{name}::{f}"))) {
        return false;
    }
    match std_functions::module(module) {
        Some(fns) if fns.contains(name) => false,
        Some(_) => match std_functions::items(module) {
            Some(items) => !items.contains(name),
            // a module whose items are not tabulated: its types are not judged (their calls with authority are effect rows)
            None => !name.starts_with(|c: char| c.is_ascii_uppercase()),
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

/// `use std::os::unix` -> `unix` (or its alias), mapped to the path it names (`["os", "unix"]`): every `use std::..` that
/// names a single module or item, so a path written through the name (`unix::fs::symlink`) is judged in full.
fn std_path_aliases(items: &[Item<'_>]) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    for item in items {
        match item {
            Item::Use { path, alias, .. } => add_path_alias(path, alias, &mut out),
            Item::Mod { items, .. } => out.extend(std_path_aliases(items)),
            _ => {}
        }
    }
    out
}

fn add_path_alias(path: &[String], alias: &Option<String>, out: &mut HashMap<String, Vec<String>>) {
    let full = path.join("::");
    let Some(rest) = full.strip_prefix("std::") else { return };
    if rest.contains(['{', '*']) {
        return;
    }
    let segs: Vec<String> = rest.split("::").map(str::to_string).collect();
    if let Some(last) = segs.last() {
        out.insert(alias.clone().unwrap_or_else(|| last.clone()), segs);
    }
}

struct Calls<'a, 'o> {
    aliases: HashMap<String, String>,
    /// Every name a `use std::..` binds, mapped to the std path it stands for (`std_path_aliases`).
    paths: HashMap<String, Vec<String>>,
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
                Item::Use { path, location, .. } => {
                    // the parser keeps a braced import as one segment: `["std::fs::{read, Metadata}"]`
                    let full = path.join("::");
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
        let full: Vec<String> = if head == "std" {
            tail.split("::").map(str::to_string).collect()
        } else if self.shadowed.contains(head) {
            return;
        } else {
            match self.paths.get(head) {
                Some(pre) => pre.iter().cloned().chain(tail.split("::").map(str::to_string)).collect(),
                None => return,
            }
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
            add_path_alias(path, alias, &mut self.paths);
            let full = path.join("::");
            if full.starts_with("std::") {
                self.refused_import(&full, location);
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
    use super::std_path_refused;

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
        for p in ["fs::read_to_string", "fs::Metadata", "process::run", "env::var", "io::stdin", "net::TcpStream::connect", "time::Instant::now", "thread::sleep", "cmp::max", "collections::HashMap::new", "vec::Vec::new", "sync::Arc::new", "fs::self"] {
            assert!(!refused(p), "{p} refused");
        }
    }
}
