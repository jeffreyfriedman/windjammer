//! The modules a single file reaches: the one rule for the interpreter's script loader
//! (`interpreter::project::script_sources`) and for the files `wj check`, `wj build`, `wj run` and `wj test` check
//! (`check::files`), so a program is checked as a whole whichever file it is started from.
//!
//! A module is looked up in the directories of [`super::project::entry_module_roots`], by the `use` and `mod` items
//! of the files reached so far. [`Reach::Build`] also follows the places only a single-file build looks in (a `mod`
//! or a bare `use` naming a file beside the naming one), so the files checked contain every file that is compiled
//! (gate: tests/script_module_checks_test.rs) as well as every file that is interpreted.

use super::project;
use super::sources::SourceFile;
use crate::parser::{Item, Program};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Where the walk starts: the entry's module path and the directories its modules are looked up in.
pub struct Start {
    pub module_path: Vec<String>,
    pub roots: Vec<PathBuf>,
}

/// Which references are followed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// `use` and `mod` items looked up in the module roots: what the interpreter loads.
    Roots,
    /// Also the files beside a naming file that a single-file build compiles.
    Build,
}

/// Anything the walk can load a file into.
pub trait Walked {
    /// The items of the file (empty when it has none to follow).
    fn items(&self) -> &[Item<'_>];
}

/// The files reached from `entry` (first), each with its module path, loaded by `load` (`None`: not followed, left out).
pub fn walk<T: Walked, E>(entry: &Path, start: &Start, reach: Reach, mut load: impl FnMut(&SourceFile) -> Result<Option<T>, E>) -> Result<Vec<(SourceFile, T)>, E> {
    let first = SourceFile { module_path: start.module_path.clone(), file: entry.to_path_buf() };
    let mut out: Vec<(SourceFile, T)> = Vec::new();
    if let Some(t) = load(&first)? {
        out.push((first, t));
    }
    let mut seen: HashSet<Vec<String>> = HashSet::from([start.module_path.clone()]);
    // canonical paths of the files placed so far: one `canonicalize` per file, not one per pair (O(n) not O(n²))
    let mut placed: HashSet<PathBuf> = out.iter().map(|(s, _)| canon(&s.file)).collect();
    let (mut i, mut beside) = (0, 0);
    loop {
        while i < out.len() {
            let base = out[i].0.module_path.clone();
            let mut wanted: Vec<Vec<String>> = Vec::new();
            referenced_modules(out[i].1.items(), &base, &mut wanted);
            i += 1;
            for path in wanted {
                for k in 1..=path.len() {
                    let prefix = path[..k].to_vec();
                    if seen.contains(&prefix) {
                        continue;
                    }
                    let Some(file) = start.roots.iter().find_map(|r| module_file(r, &prefix)) else {
                        if start.roots.iter().any(|r| r.join(prefix.join("/")).is_dir()) {
                            continue; // a directory module without mod.wj: keep walking
                        }
                        break;
                    };
                    seen.insert(prefix.clone());
                    placed.insert(canon(&file));
                    let source = SourceFile { module_path: prefix, file };
                    if let Some(t) = load(&source)? {
                        out.push((source, t));
                    }
                }
            }
        }
        // only once the module roots are exhausted: a file they place keeps that place
        if reach == Reach::Roots || beside == out.len() {
            return Ok(out);
        }
        while beside < out.len() {
            let found = files_beside(&out[beside].0.file, out[beside].1.items(), entry);
            beside += 1;
            for file in found {
                if !placed.insert(canon(&file)) {
                    continue;
                }
                let module_path = path_under(&start.roots, &file);
                seen.insert(module_path.clone());
                let source = SourceFile { module_path, file };
                if let Some(t) = load(&source)? {
                    out.push((source, t));
                }
            }
        }
    }
}

/// Every file the program `entry` starts reaches, entry first.
/// A file that does not parse is part of the program (its own parse error is reported); nothing is reached from it.
pub fn reached_files(entry: &Path) -> Vec<SourceFile> {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let start = start_of(entry, || std::fs::read_to_string(entry).is_ok_and(|t| declares_main(ParsedItems::parse(entry, t).items())));
    let found: Result<_, std::convert::Infallible> = walk(entry, &start, Reach::Build, |s| Ok(Some(ParsedItems::cached(&s.file))));
    let Ok(found) = found;
    std::panic::set_hook(previous);
    let mut out: Vec<SourceFile> = Vec::with_capacity(found.len());
    let mut kept: HashSet<PathBuf> = HashSet::with_capacity(found.len());
    for (s, _) in found {
        if kept.insert(canon(&s.file)) {
            out.push(s);
        }
    }
    out
}

/// Where the walk from `entry` starts; `has_main` says whether the file declares `fn main` (asked only when it matters).
///
/// A crate root and a script are the root of their module tree. A file of a package's source tree that starts no
/// program is the module it is in the package, so the paths it names mean what they mean in a project build.
pub fn start_of(entry: &Path, has_main: impl FnOnce() -> bool) -> Start {
    let mut roots = project::entry_module_roots(entry);
    let mut add_first = |r: PathBuf| {
        roots.retain(|x| !same_file(x, &r));
        roots.insert(0, r);
    };
    let manifest = project::find_manifest_dir(entry);
    if project::is_crate_root_entry(entry) {
        let own = roots_first(entry);
        let source_root = project::source_root_for(entry, manifest.as_deref());
        if !same_file(&own, &source_root) && !source_root.as_os_str().is_empty() {
            add_first(source_root);
        }
        return Start { module_path: Vec::new(), roots };
    }
    if let Some(source) = manifest.map(|p| package_source(&p)) {
        let file = canon(entry);
        if file.starts_with(&source) && !has_main() {
            let module_path = crate::resolve::module_path_from_file(&source, &file);
            add_first(source);
            return Start { module_path, roots };
        }
    }
    Start { module_path: Vec::new(), roots }
}

/// Whether the file's items declare `fn main`.
pub fn declares_main(items: &[Item<'_>]) -> bool {
    items.iter().any(|i| matches!(i, Item::Function { decl, .. } if decl.name == "main" && decl.parent_type.is_none()))
}

/// One file read and parsed for its `use` / `mod` items only.
pub struct ParsedItems(Option<(crate::parser::Parser, Program<'static>)>);

impl ParsedItems {
    /// A file that names no module is not parsed.
    pub fn read(file: &Path) -> Self {
        match std::fs::read_to_string(file) {
            Ok(text) if names_a_module(&text) => Self::parse(file, text),
            _ => Self(None),
        }
    }

    /// [`ParsedItems::read`] once per file version in this process: `wj test` walks one package from every test
    /// file, and each walk would otherwise parse the whole package again.
    pub fn cached(file: &Path) -> std::rc::Rc<Self> {
        use std::cell::RefCell;
        use std::collections::HashMap;
        type Key = (PathBuf, Option<std::time::SystemTime>, u64);
        thread_local! {
            static CACHE: RefCell<HashMap<Key, std::rc::Rc<ParsedItems>>> = RefCell::new(HashMap::new());
        }
        let meta = std::fs::metadata(file).ok();
        let key: Key = (canon(file), meta.as_ref().and_then(|m| m.modified().ok()), meta.as_ref().map_or(0, |m| m.len()));
        if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
            return hit;
        }
        let parsed = std::rc::Rc::new(Self::read(file));
        CACHE.with(|c| c.borrow_mut().insert(key, parsed.clone()));
        parsed
    }

    fn parse(file: &Path, text: String) -> Self {
        let name = file.to_string_lossy().to_string();
        // the front end may panic on text it cannot read; the file's own check reports it
        let parsed = std::panic::catch_unwind(move || {
            let tokens = crate::lexer::Lexer::new(&text).tokenize_with_locations();
            let mut parser = crate::parser::Parser::new_with_source(tokens, name, text);
            parser.parse().ok().map(|p| (parser, p))
        });
        Self(parsed.ok().flatten())
    }
}

impl Walked for ParsedItems {
    fn items(&self) -> &[Item<'_>] {
        self.0.as_ref().map(|(_, p)| &p.items[..]).unwrap_or_default()
    }
}

impl Walked for std::rc::Rc<ParsedItems> {
    fn items(&self) -> &[Item<'_>] {
        self.as_ref().items()
    }
}

/// Whether the text has a `mod` or a `use` of anything but the standard library, so a parse can find a module in it.
fn names_a_module(text: &str) -> bool {
    use crate::lexer::Token;
    let text = text.to_string();
    // text the lexer cannot read is reported by the file's own check
    std::panic::catch_unwind(move || {
        let tokens = crate::lexer::Lexer::new(&text).tokenize_with_locations();
        tokens.iter().enumerate().any(|(i, t)| match &t.token {
            Token::Mod => true,
            Token::Use => !matches!(tokens.get(i + 1).map(|n| &n.token), Some(Token::Ident(head)) if is_std(head)),
            _ => false,
        })
    })
    .unwrap_or(false)
}

fn is_std(head: &str) -> bool {
    matches!(head, "std" | "core" | "alloc")
}

/// The directory a package's modules live in: `<package>/src` when there is one, else the package.
fn package_source(package: &Path) -> PathBuf {
    let src = package.join(project::PACKAGE_SOURCE_DIR);
    if src.is_dir() { src } else { package.to_path_buf() }
}

fn roots_first(entry: &Path) -> PathBuf {
    entry.parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn canon(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    a == b || canon(a) == canon(b)
}

/// The module path of `file` under the innermost of `roots` that holds it.
pub fn path_under(roots: &[PathBuf], file: &Path) -> Vec<String> {
    let file = canon(file);
    let base = roots.iter().map(|r| canon(r)).filter(|r| file.starts_with(r)).max_by_key(|r| r.components().count());
    match base {
        Some(b) => crate::resolve::module_path_from_file(&b, &file),
        None => file.file_stem().map(|s| vec![s.to_string_lossy().to_string()]).unwrap_or_default(),
    }
}

pub(crate) fn module_file(root: &Path, path: &[String]) -> Option<PathBuf> {
    let rel = path.join("/");
    [root.join(format!("{}.wj", rel)), root.join(&rel).join("mod.wj")].into_iter().find(|p| p.is_file() && spelled_so(root, p))
}

/// Whether the directories hold `file` under exactly this spelling below `root`: on a file system that ignores case,
/// `use domain::Hub` (an item) must not find the module `domain/hub.wj`.
fn spelled_so(root: &Path, file: &Path) -> bool {
    let mut dir = root.to_path_buf();
    file.strip_prefix(root).is_ok_and(|rel| {
        rel.components().all(|c| {
            let listed = std::fs::read_dir(if dir.as_os_str().is_empty() { Path::new(".") } else { &dir })
                .is_ok_and(|names| names.flatten().any(|e| e.file_name() == c.as_os_str()));
            dir.push(c);
            listed
        })
    })
}

/// The files beside `file` (and beside the entry) that a single-file build reads for its `mod name` and
/// `use name::..` items (`compiler::lone_script_modules`, `sources::with_sibling_imports`).
fn files_beside(file: &Path, items: &[Item<'_>], entry: &Path) -> Vec<PathBuf> {
    let dir = file.parent().unwrap_or(Path::new("."));
    let children = if file.file_stem().is_some_and(|s| s == "mod") { dir.to_path_buf() } else { dir.join(file.file_stem().unwrap_or_default()) };
    let mut out = Vec::new();
    let mut add = |found: Option<PathBuf>| out.extend(found.filter(|f| f.as_path() != file));
    for item in items {
        match item {
            Item::Mod { name, items, .. } if items.is_empty() => {
                add(project::module_file_in(dir, name).filter(|f| f.as_path() != file).or_else(|| project::module_file_in(&children, name)));
            }
            Item::Use { path, .. } => {
                let joined = path.join("::");
                let head = joined.split("::").next().unwrap_or("");
                if !head.is_empty() && !is_std(head) {
                    add(project::module_file_in(&roots_first(entry), head));
                }
            }
            _ => {}
        }
    }
    out
}

/// The paths of a `use` written with groups: `a::{b, c::{d}}` is `a::b` and `a::c::d`; `self` in a group is the
/// path before it.
fn ungrouped(path: &str) -> Vec<String> {
    let Some(open) = path.find('{') else {
        let plain = path.split(" as ").next().unwrap_or(path).trim();
        return vec![plain.strip_suffix("::self").unwrap_or(plain).to_string()];
    };
    let (head, rest) = (path[..open].trim(), &path[open + 1..]);
    let inner = rest.rfind('}').map_or(rest, |c| &rest[..c]);
    let (mut depth, mut from) = (0usize, 0);
    let mut parts = Vec::new();
    for (i, c) in inner.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&inner[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&inner[from..]);
    parts.into_iter().map(str::trim).filter(|p| !p.is_empty()).flat_map(|p| ungrouped(&format!("{head}{p}"))).collect()
}

/// Module paths a file's `use`/`mod` items may refer to, relative to the file's module and to the root.
pub(crate) fn referenced_modules(items: &[Item<'_>], base: &[String], out: &mut Vec<Vec<String>>) {
    for item in items {
        match item {
            Item::Use { path, .. } => ungrouped(&path.join("::")).iter().for_each(|p| used_modules(p, base, out)),
            Item::Mod { name, items, .. } => {
                let mut p = base.to_vec();
                p.push(name.clone());
                if items.is_empty() {
                    out.push(p);
                } else {
                    referenced_modules(items, &p, out);
                }
            }
            _ => {}
        }
    }
}

/// The module paths one `use` path without groups may name.
fn used_modules(path: &str, base: &[String], out: &mut Vec<Vec<String>>) {
    let mut segs: Vec<String> = Vec::new();
    for part in path.split("::").filter(|p| !p.is_empty()) {
        if segs.is_empty() {
            if let Some(r) = part.strip_prefix("./") {
                segs.push("self".into());
                segs.push(r.into());
                continue;
            }
            if part.starts_with("../") {
                for _ in 0..part.matches("../").count() {
                    segs.push("super".into());
                }
                let r = part.trim_start_matches("../");
                if !r.is_empty() {
                    segs.push(r.into());
                }
                continue;
            }
        }
        segs.push(part.to_string());
    }
    let mut cur: Vec<String> = base.to_vec();
    let mut rel = segs.as_slice();
    let mut anchored = false;
    while let Some((h, t)) = rel.split_first() {
        match h.as_str() {
            "crate" => cur.clear(),
            "self" => {}
            "super" => {
                cur.pop();
            }
            _ => break,
        }
        anchored = true;
        rel = t;
    }
    if rel.first().is_some_and(|h| is_std(h)) {
        return;
    }
    let mut p = cur;
    p.extend(rel.iter().filter(|s| *s != "*").cloned());
    out.push(p);
    if !anchored && !base.is_empty() {
        out.push(rel.iter().filter(|s| *s != "*").cloned().collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_are_every_path_they_name() {
        assert_eq!(ungrouped("crate::a::b"), ["crate::a::b"]);
        assert_eq!(ungrouped("crate::{a, b::{c, self}}"), ["crate::a", "crate::b::c", "crate::b"]);
        assert_eq!(ungrouped("a::{x as y}"), ["a::x"]);
    }

    #[test]
    fn an_item_named_like_a_module_but_for_case_is_not_the_module() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("hub.wj"), "pub struct Hub {}\n").unwrap();
        assert!(module_file(d.path(), &["hub".to_string()]).is_some());
        assert!(module_file(d.path(), &["Hub".to_string()]).is_none());
    }

    #[test]
    fn a_script_reaches_its_packages_modules_through_modules() {
        let d = tempfile::tempdir().unwrap();
        let w = |rel: &str, s: &str| {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        w("wj.toml", "[package]\nname = \"p\"\n");
        w("tools/t.wj", "use crate::outer::{go}\nfn main() { go() }\n");
        w("src/outer.wj", "use crate::inner::deep\npub fn go() { deep() }\n");
        w("src/inner.wj", "pub fn deep() {}\n");
        w("src/unrelated.wj", "pub fn f() {}\n");
        let entry = d.path().join("tools/t.wj");
        let got: Vec<String> = reached_files(&entry).iter().map(|s| s.module_path.join("::")).collect();
        assert_eq!(got, ["", "outer", "inner"]);
    }
}
