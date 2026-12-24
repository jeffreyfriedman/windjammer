//! What one run learns about the file system, kept so it is learned once: the canonical path of a file, whether a
//! path is a file, the names a directory lists, which file holds a module, and the module items of a file (read,
//! lexed and parsed once).
//!
//! A run that walks many programs over one source tree (`wj test` over a directory of test files, each reaching the
//! same modules) asks these questions again and again; with one memo passed down it asks each once. The memo is
//! owned by the run and passed explicitly, never a static (the parse share of `interpreter::parse_share` works the
//! same way). It is not shared between threads. Files do not change while a run is in progress: a file edited
//! meanwhile is read as it was when first asked about.

use super::script_modules::{ParsedItems, Walked};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// How much work a memo did: each count is a miss, a question that reached the file system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkCounts {
    /// Files read from disk and lexed or parsed.
    pub file_reads: usize,
    /// `canonicalize` calls.
    pub canonicalizes: usize,
    /// `is_file` checks and directory listings.
    pub stats: usize,
}

/// A module asked for: the directory searched and the module path in it.
type ModuleKey = (PathBuf, Vec<String>);

#[derive(Default)]
pub struct FsMemo {
    canon: RefCell<HashMap<PathBuf, Option<PathBuf>>>,
    is_file: RefCell<HashMap<PathBuf, bool>>,
    listings: RefCell<HashMap<PathBuf, Rc<HashSet<OsString>>>>,
    modules: RefCell<HashMap<ModuleKey, Option<PathBuf>>>,
    named: RefCell<HashMap<PathBuf, Rc<ParsedItems>>>,
    whole: RefCell<HashMap<PathBuf, Rc<ParsedItems>>>,
    texts: RefCell<HashMap<PathBuf, Option<Rc<str>>>>,
    file_reads: Cell<usize>,
    canonicalizes: Cell<usize>,
    stats: Cell<usize>,
}

impl FsMemo {
    pub fn new() -> Self {
        Self::default()
    }

    /// The work done so far.
    pub fn counts(&self) -> WorkCounts {
        WorkCounts { file_reads: self.file_reads.get(), canonicalizes: self.canonicalizes.get(), stats: self.stats.get() }
    }

    /// The canonical path of `p`, or `p` itself when it has none.
    pub fn canon(&self, p: &Path) -> PathBuf {
        self.canon_existing(p).unwrap_or_else(|| p.to_path_buf())
    }

    /// The canonical path of `p`; `None` when it does not exist.
    pub fn canon_existing(&self, p: &Path) -> Option<PathBuf> {
        if let Some(c) = self.canon.borrow().get(p) {
            return c.clone();
        }
        self.canonicalizes.set(self.canonicalizes.get() + 1);
        let c = p.canonicalize().ok();
        self.canon.borrow_mut().insert(p.to_path_buf(), c.clone());
        c
    }

    /// Whether `a` and `b` are the same file.
    pub fn same_file(&self, a: &Path, b: &Path) -> bool {
        a == b || self.canon(a) == self.canon(b)
    }

    pub fn is_file(&self, p: &Path) -> bool {
        if let Some(f) = self.is_file.borrow().get(p) {
            return *f;
        }
        self.stats.set(self.stats.get() + 1);
        let f = p.is_file();
        self.is_file.borrow_mut().insert(p.to_path_buf(), f);
        f
    }

    /// The names `dir` lists (none when it cannot be read).
    pub fn listing(&self, dir: &Path) -> Rc<HashSet<OsString>> {
        if let Some(l) = self.listings.borrow().get(dir) {
            return l.clone();
        }
        self.stats.set(self.stats.get() + 1);
        let names: HashSet<OsString> = std::fs::read_dir(if dir.as_os_str().is_empty() { Path::new(".") } else { dir })
            .map(|rd| rd.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        let names = Rc::new(names);
        self.listings.borrow_mut().insert(dir.to_path_buf(), names.clone());
        names
    }

    /// The file of the module `path` below `root` (`a/b.wj` or `a/b/mod.wj`, spelled exactly so).
    pub fn module_file(&self, root: &Path, path: &[String]) -> Option<PathBuf> {
        let key = (root.to_path_buf(), path.to_vec());
        if let Some(found) = self.modules.borrow().get(&key) {
            return found.clone();
        }
        let rel = path.join("/");
        let found = [root.join(format!("{rel}.wj")), root.join(&rel).join("mod.wj")].into_iter().find(|p| self.is_file(p) && self.spelled_so(root, p));
        self.modules.borrow_mut().insert(key, found.clone());
        found
    }

    /// Whether the directories hold `file` under exactly this spelling below `root`: on a file system that ignores
    /// case, `use domain::Hub` (an item) must not find the module `domain/hub.wj`.
    fn spelled_so(&self, root: &Path, file: &Path) -> bool {
        let mut dir = root.to_path_buf();
        file.strip_prefix(root).is_ok_and(|rel| {
            rel.components().all(|c| {
                let listed = self.listing(&dir).contains(c.as_os_str());
                dir.push(c);
                listed
            })
        })
    }

    /// The file of the top-level module `name` in `root` (`name.wj` or `name/mod.wj`).
    pub fn module_file_in(&self, root: &Path, name: &str) -> Option<PathBuf> {
        [root.join(format!("{name}.wj")), root.join(name).join("mod.wj")].into_iter().find(|p| self.is_file(p))
    }

    /// `file` read and parsed for the modules it names (not parsed when it names none), once.
    pub fn items(&self, file: &Path) -> Rc<ParsedItems> {
        self.parsed_once(&self.named, file, ParsedItems::read)
    }

    /// `file` read and parsed in full, once (the walk's entry, asked whether it declares `fn main`).
    pub fn whole(&self, file: &Path) -> Rc<ParsedItems> {
        self.parsed_once(&self.whole, file, |f| match std::fs::read_to_string(f) {
            Ok(text) => ParsedItems::parse(f, text),
            Err(_) => ParsedItems::empty(),
        })
    }

    /// The text of `file` (`None` when it cannot be read), read once.
    pub fn text(&self, file: &Path) -> Option<Rc<str>> {
        let key = self.canon(file);
        if let Some(t) = self.texts.borrow().get(&key) {
            return t.clone();
        }
        self.file_reads.set(self.file_reads.get() + 1);
        let text: Option<Rc<str>> = std::fs::read_to_string(file).ok().map(Rc::from);
        self.texts.borrow_mut().insert(key, text.clone());
        text
    }

    fn parsed_once(&self, cache: &RefCell<HashMap<PathBuf, Rc<ParsedItems>>>, file: &Path, parse: impl FnOnce(&Path) -> ParsedItems) -> Rc<ParsedItems> {
        let key = self.canon(file);
        if let Some(p) = cache.borrow().get(&key) {
            return p.clone();
        }
        self.file_reads.set(self.file_reads.get() + 1);
        let parsed = Rc::new(parse(file));
        cache.borrow_mut().insert(key, parsed.clone());
        parsed
    }
}

impl Walked for Rc<ParsedItems> {
    fn items(&self) -> &[crate::parser::Item<'_>] {
        (**self).items()
    }
}
