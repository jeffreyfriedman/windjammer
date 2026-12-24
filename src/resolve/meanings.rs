//! Everything a path can mean, for a check that must see what lies outside of the program.
//!
//! `lookup` answers with the program's definitions alone where there are any. A name can also reach std: `use std::fs`
//! beside `use crate::helper::fs`, or a glob of a std module two imports away. This lookup keeps both. It follows Rust's
//! rule instead of walking from where a lookup starts: a module's own items and named imports hide its globs, and globs
//! bring in what every module they reach has. A ring of globs is then a set of modules, each looked at once.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use super::collect::Collected;
use super::def::{DefId, DefKind};
use super::lookup::{accepts, glob_withholds, Found, Ns};
use super::uses::Binding;

type Key = (DefId, String, Ns);

/// Named imports that import each other can be followed in many ways. Past this many lookups for one path there is no
/// answer.
const LIMIT: usize = 20_000;

/// The longest path outside of the program that is told apart: one that goes round a glob of itself grows without end.
const LONGEST: usize = 8;

/// What is known of a path outside of the program, for a name that a glob brings in: the path ends with the name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Outside {
    Declared,
    Undeclared,
    /// It is in a crate whose names are not known here. Such paths are not told apart below the crate.
    Unknown,
}

type Judge = fn(&[String]) -> Outside;

/// What a name means, and what it would be if a glob brought it in that is not known to have it. The guesses count only
/// where nothing else has the name, so that the path is still reported.
#[derive(Clone, Default)]
struct Name {
    found: Vec<Found>,
    guessed: Vec<Found>,
}

/// The meanings of the names of one program.
pub struct Meanings<'c, 'a> {
    scopes: &'c Collected<'a>,
    judge: Judge,
    /// What the globs of each module import from.
    globs: HashMap<DefId, Vec<Found>>,
    /// A glob was not followed to its end, so any answer could miss something.
    given_up: bool,
    answers: RefCell<HashMap<Key, Name>>,
}

/// One question: the named imports it is inside of.
struct Asked {
    running: Vec<Key>,
    /// An answer was left out because its lookup was running: what is found around it holds for this question alone.
    cut: bool,
    left: usize,
    /// No guesses: what is found nowhere is nothing, and not a crate of that name.
    known_only: bool,
}

impl Asked {
    fn new() -> Asked {
        Asked { running: Vec::new(), cut: false, left: LIMIT, known_only: false }
    }
}

fn add(out: &mut Vec<Found>, found: impl IntoIterator<Item = Found>) {
    for f in found {
        if !out.contains(&f) {
            out.push(f);
        }
    }
}

fn has_def(found: &[Found]) -> bool {
    found.iter().any(|f| matches!(f, Found::Def(_)))
}

impl<'c, 'a> Meanings<'c, 'a> {
    /// The crates a path can start with are `scopes`' declared ones ([`Collected::declared_crates`]); their names
    /// are not known here.
    pub fn new(scopes: &'c Collected<'a>, judge: Judge) -> Self {
        let mut meanings =
            Meanings { scopes, judge, globs: HashMap::new(), given_up: false, answers: RefCell::default() };
        meanings.follow_globs();
        meanings
    }

    /// Everything the path `segs` written in `module` can mean, its last name as a value, or as a module or type where no
    /// value has it. `None` when the imports go round in more ways than are followed, so something could be missing.
    pub fn of_path(&self, module: DefId, segs: &[String]) -> Option<Vec<Found>> {
        let mut asked = Asked::new();
        let found = self.path(module, segs, Ns::Value, &mut asked);
        (asked.left > 0 && !self.given_up).then_some(found)
    }

    /// The path to `name` in `path`, which is outside of the program.
    fn below(&self, mut path: Vec<String>, name: &str) -> Found {
        if path.len() < LONGEST && (self.judge)(&path) != Outside::Unknown {
            path.push(name.to_string());
        }
        Found::External(path)
    }

    /// The modules outside of the program that `module`, and the crate root whose scope is searched next, imports with a glob.
    pub fn outside_globs(&self, module: DefId) -> Vec<Vec<String>> {
        let scopes = if module == self.scopes.root { vec![module] } else { vec![module, self.scopes.root] };
        let targets = scopes.iter().filter_map(|m| self.globs.get(m)).flatten();
        targets.filter_map(|f| if let Found::External(p) = f { Some(p.clone()) } else { None }).collect()
    }

    /// Find what each glob imports from. The path of a glob can itself start with a name that a glob brings in, so this is
    /// repeated until nothing changes; if that does not end by itself, nothing found is given up again. A path that leads
    /// to nothing known is taken for a crate only then: a crate could have any name, and would answer for the others.
    fn follow_globs(&mut self) {
        let scopes = self.scopes;
        let mut globs: Vec<(DefId, &[String])> = Vec::new();
        for (module, scope) in &scopes.modules {
            let of_module = scope.uses.iter().filter(|u| u.binding == Binding::Glob);
            globs.extend(of_module.map(|u| (*module, u.segments.as_slice())));
        }
        globs.sort();
        let mut targets: Vec<Vec<Found>> = vec![Vec::new(); globs.len()];
        for round in 0.. {
            let mut changed = false;
            for (i, (module, segs)) in globs.iter().enumerate() {
                let mut asked = Asked { known_only: true, ..Asked::new() };
                let mut now = self.path(*module, segs, Ns::Type, &mut asked);
                self.given_up |= asked.left == 0;
                if round > globs.len() {
                    add(&mut now, targets[i].iter().cloned());
                }
                changed |= now.len() != targets[i].len() || now.iter().any(|f| !targets[i].contains(f));
                targets[i] = now;
            }
            self.set_globs(&globs, &targets);
            if !changed {
                break;
            }
        }
        for (i, (module, segs)) in globs.iter().enumerate() {
            if targets[i].is_empty() {
                targets[i] = self.path(*module, segs, Ns::Type, &mut Asked::new());
            }
        }
        self.set_globs(&globs, &targets);
    }

    fn set_globs(&mut self, globs: &[(DefId, &[String])], targets: &[Vec<Found>]) {
        self.answers.borrow_mut().clear();
        self.globs.clear();
        for ((module, _), found) in globs.iter().zip(targets) {
            add(self.globs.entry(*module).or_default(), found.iter().cloned());
        }
    }

    fn path(&self, module: DefId, segs: &[String], ns: Ns, asked: &mut Asked) -> Vec<Found> {
        let Some((first, rest)) = segs.split_first() else { return Vec::new() };
        let first_ns = if rest.is_empty() { ns } else { Ns::Type };
        let Name { found: mut cur, mut guessed } = self.name(module, first, first_ns, asked);
        if cur.is_empty() {
            // a type of that name here does not hide a value at the root: both are meanings
            cur = self.value_or_type(module, first, first_ns, asked).found;
            if module != self.scopes.root {
                let at_root = self.value_or_type(self.scopes.root, first, first_ns, asked);
                add(&mut cur, at_root.found);
                add(&mut guessed, at_root.guessed);
            }
        }
        let is_crate = self.scopes.declared_crates.contains(first);
        if cur.is_empty() && !is_crate {
            if asked.known_only {
                return Vec::new();
            }
            cur = self.best(guessed);
        }
        if cur.is_empty() {
            return vec![Found::External(segs.to_vec())];
        }
        for (i, seg) in rest.iter().enumerate() {
            let last = i + 1 == rest.len();
            let was_root = cur.contains(&Found::Def(self.scopes.root));
            let mut next = Vec::new();
            for f in cur {
                match f {
                    Found::Def(d) => add(&mut next, self.member(d, seg, if last { ns } else { Ns::Type }, asked)),
                    Found::External(p) => add(&mut next, [self.below(p, seg)]),
                }
            }
            cur = next;
            if cur.is_empty() && (!last || was_root) {
                if asked.known_only {
                    return cur;
                }
                // a module (file) we were not given: outside the program, not a typo
                return vec![Found::External(segs[..=i + 1].to_vec())];
            }
        }
        cur
    }

    /// Of the guesses, a crate that is not known here before a module that is known not to have the name.
    fn best(&self, mut guessed: Vec<Found>) -> Vec<Found> {
        let unknown = |f: &Found| matches!(f, Found::External(p) if (self.judge)(p) == Outside::Unknown);
        if guessed.iter().any(unknown) {
            guessed.retain(unknown);
        }
        guessed
    }

    fn member(&self, def: DefId, name: &str, ns: Ns, asked: &mut Asked) -> Vec<Found> {
        let d = self.scopes.defs.get(def);
        match (&d.kind, &d.alias_target) {
            (DefKind::Module, _) => {
                let Name { found, guessed } = self.value_or_type(def, name, ns, asked);
                if found.is_empty() && !asked.known_only { self.best(guessed) } else { found }
            }
            (DefKind::Enum, _) if ns == Ns::Value => self.scopes.variant_named(def, name),
            (DefKind::TypeAlias, Some(target)) => {
                let mut segs: Vec<String> = target.split("::").map(str::to_string).collect();
                segs.push(name.to_string());
                self.unless_running((def, name.to_string(), ns), asked, |asked| self.path(d.module, &segs, ns, asked))
            }
            _ => Vec::new(),
        }
    }

    /// `find`, or nothing when it is running already: an import of itself brings nothing in.
    fn unless_running(&self, key: Key, asked: &mut Asked, find: impl FnOnce(&mut Asked) -> Vec<Found>) -> Vec<Found> {
        asked.left = asked.left.saturating_sub(1);
        if asked.left == 0 || asked.running.contains(&key) {
            asked.cut = true;
            return Vec::new();
        }
        asked.running.push(key);
        let found = find(asked);
        asked.running.pop();
        found
    }

    /// `name`, and for the value that was asked for the module or type of that name where no value has it: `use` names all of
    /// them alike. What an import on the way brings in is looked up as it is, so that a type never hides a value.
    fn value_or_type(&self, module: DefId, name: &str, ns: Ns, asked: &mut Asked) -> Name {
        let answer = self.name(module, name, ns, asked);
        if ns == Ns::Type || !answer.found.is_empty() || !asked.running.is_empty() {
            return answer;
        }
        let as_type = self.name(module, name, Ns::Type, asked);
        if as_type.found.is_empty() { answer } else { as_type }
    }

    /// What `name` means in `module`: its own items and imports, else what its globs bring in, else (ADR-0040) an item of a
    /// child module.
    fn name(&self, module: DefId, name: &str, ns: Ns, asked: &mut Asked) -> Name {
        if let Some(special) = self.scopes.special_segment(module, name) {
            return Name { found: if ns == Ns::Type { special } else { Vec::new() }, ..Name::default() };
        }
        let key = (module, name.to_string(), ns);
        if let Some(found) = self.answers.borrow().get(&key) {
            return found.clone();
        }
        let outer_cut = std::mem::take(&mut asked.cut);
        let found = self.search(module, name, ns, asked);
        if !asked.cut {
            self.answers.borrow_mut().insert(key, found.clone());
        }
        asked.cut |= outer_cut;
        found
    }

    fn search(&self, module: DefId, name: &str, ns: Ns, asked: &mut Asked) -> Name {
        let Name { mut found, mut guessed } = Name::default();
        let (mut seen, mut next) = (HashSet::from([module]), vec![module]);
        let mut searched = Vec::new();
        while let Some(module) = next.pop() {
            let own = self.unless_running((module, name.to_string(), ns), asked, |asked| self.own(module, name, ns, asked));
            if !own.is_empty() {
                add(&mut found, own);
                continue;
            }
            searched.push(module);
            for target in self.globs.get(&module).into_iter().flatten() {
                match target {
                    Found::Def(d) if self.scopes.defs.get(*d).kind == DefKind::Module => {
                        if seen.insert(*d) {
                            next.push(*d);
                        }
                    }
                    Found::Def(d) => add(&mut found, self.member(*d, name, ns, asked)),
                    // an external crate's glob does not supply a crate head (`glob_withholds`)
                    Found::External(p) if glob_withholds(p, name, &self.scopes.declared_crates) => {}
                    Found::External(p) => {
                        let mut path = p.clone();
                        path.push(name.to_string());
                        let into = if (self.judge)(&path) == Outside::Declared { &mut found } else { &mut guessed };
                        add(into, [self.below(p.clone(), name)]);
                    }
                }
            }
        }
        if !has_def(&found) {
            for module in searched {
                add(&mut found, self.scopes.lookup_child_reexports(module, name, ns, &mut Vec::new()));
            }
        }
        let own_name = ns == Ns::Type && self.scopes.own_name.as_deref() == Some(name);
        if found.is_empty() && own_name && self.scopes.crate_root_of(module) == self.scopes.root {
            // the package's own library name, as in `lookup`
            found.push(Found::Def(self.scopes.root));
        }
        Name { found, guessed }
    }

    /// The items of `module` and what its named imports bring in.
    fn own(&self, module: DefId, name: &str, ns: Ns, asked: &mut Asked) -> Vec<Found> {
        let scope = &self.scopes.modules[&module];
        let items = scope.items.get(name).into_iter().flatten();
        let mut found: Vec<Found> = items.filter(|d| accepts(self.scopes.defs.get(**d), ns)).map(|d| Found::Def(*d)).collect();
        for u in &scope.uses {
            if u.binding == Binding::Named(name.to_string()) {
                add(&mut found, self.path(module, &u.segments, ns, asked));
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::resolve::{collect_scopes, ParsedFile};

    /// A std of one module, `std::disk`, that declares `open` and the type `Handle`.
    fn small_std(path: &[String]) -> Outside {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        match path[..] {
            ["std"] | ["std", "disk"] | ["std", "disk", "open" | "Handle"] => Outside::Declared,
            ["std", ..] => Outside::Undeclared,
            _ => Outside::Unknown,
        }
    }

    /// The scopes of a program of `(module, text)` files, its declared crates `declared` (std's roots besides).
    fn scopes_of(files: &[(&str, String)], declared: &[&str]) -> Collected<'static> {
        let parsed: Vec<ParsedFile<'static>> = files
            .iter()
            .map(|(module, text)| {
                let parser = Box::leak(Box::new(Parser::new(Lexer::new(text).tokenize_with_locations())));
                let program = Box::leak(Box::new(parser.parse().expect("parse")));
                ParsedFile::new(split(module), format!("{module}.wj").into(), program)
            })
            .collect();
        let mut scopes = collect_scopes(&parsed);
        scopes.declare_crates(declared.iter().copied());
        scopes
    }

    fn split(path: &str) -> Vec<String> {
        path.split("::").filter(|s| !s.is_empty()).map(str::to_string).collect()
    }

    /// What `path` in `module` can reach outside of the program, and whether the program has it, for a program of
    /// `(module, text)` that declares the crate `helper`.
    fn meanings(files: &[(&str, String)], module: &str, path: &str) -> (Vec<String>, bool) {
        let scopes = scopes_of(files, &["helper"]);
        let module = scopes.module_at(&split(module)).expect("module");
        let found = Meanings::new(&scopes, small_std).of_path(module, &split(path)).expect("short enough");
        let outside = found.iter().filter_map(|f| if let Found::External(p) = f { Some(p.join("::")) } else { None });
        (outside.collect(), has_def(&found))
    }

    /// `small_std`, and a crate module `helper::m` that declares every name: what its glob would supply is then found,
    /// not guessed, so that only `glob_withholds` keeps a crate head out of it.
    fn helper_declares_all(path: &[String]) -> Outside {
        match path.split_first() {
            Some((root, [m, ..])) if root == "helper" && m == "m" => Outside::Declared,
            _ => small_std(path),
        }
    }

    /// Every meaning of `path` at the root of `scopes`, exactly: `def <path>` for the program's, the full path for
    /// others.
    fn exact(scopes: &Collected<'_>, path: &str) -> Vec<String> {
        let meanings = Meanings::new(scopes, helper_declares_all);
        let found = meanings.of_path(scopes.root, &split(path)).expect("short enough");
        found
            .iter()
            .map(|f| match f {
                Found::Def(d) => format!("def {}", scopes.defs.get(*d).path),
                Found::External(p) => p.join("::"),
            })
            .collect()
    }

    /// The glob's own head, a crate the program does not declare, is not a member of the glob.
    // Must-fail: drop the own-head clause of `glob_withholds` and this is `helper::m::helper::m::g`.
    #[test]
    fn an_external_glob_does_not_supply_its_own_head() {
        let scopes = scopes_of(&files(&[("", "use helper::m::*\n")]), &[]);
        assert_eq!(exact(&scopes, "helper::m::g"), ["helper::m::g"]);
        assert_eq!(exact(&scopes, "g"), ["helper::m::g"]);
    }

    /// Another declared crate is not a member of a crate module's glob.
    // Must-fail: leave the declared set out of `glob_withholds` and this is `helper::m::other::f`.
    #[test]
    fn an_external_glob_does_not_supply_another_declared_crate() {
        let scopes = scopes_of(&files(&[("", "use helper::m::*\n")]), &["other"]);
        assert_eq!(exact(&scopes, "other::f"), ["other::f"]);
        assert_eq!(exact(&scopes, "std::disk::open"), ["std::disk::open"]);
    }

    /// The package's own library name under an external glob names the program root.
    // Must-fail: leave the own name out of the declared set and this is `helper::m::app::f`.
    #[test]
    fn the_own_library_name_is_not_supplied_by_an_external_glob() {
        let mut scopes = scopes_of(&files(&[("", "use helper::m::*\npub fn f() -> int { 1 }\n")]), &["app"]);
        scopes.own_name = Some("app".to_string());
        assert_eq!(exact(&scopes, "app::f"), ["def f"]);
    }

    /// A glob of the program still supplies the names of its module.
    #[test]
    fn a_local_glob_still_resolves_its_names() {
        let program = files(&[("", "mod own\nuse crate::own::*\n"), ("own", "pub fn f() -> int { 1 }\n")]);
        let scopes = scopes_of(&program, &["own"]);
        assert_eq!(exact(&scopes, "f"), ["def own::f"]);
    }

    fn files(texts: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
        texts.iter().map(|(m, t)| (*m, t.to_string())).collect()
    }

    /// Each module of the ring is looked at once for a name, so the work grows with its imports and not with the paths
    /// through it.
    // Must-fail: take `seen` out of `search` and this does not end.
    #[test]
    fn a_ring_of_globs_is_searched_module_by_module() {
        let n = 40;
        let mut files: Vec<(&str, String)> = Vec::new();
        for i in 0..n {
            let globs: String = (0..n).filter(|j| *j != i).map(|j| format!("use crate::m{j}::*\n")).collect();
            let last = if i + 1 == n { "pub use std::disk\nuse std::disk::*\npub fn only_here() -> int { 1 }\n" } else { "" };
            files.push((Box::leak(format!("m{i}").into_boxed_str()), format!("{globs}{last}")));
        }
        let mods: String = (0..n).map(|i| format!("mod m{i}\n")).collect();
        files.push(("", format!("{mods}use m0::*\n")));
        for module in ["", "m0", "m39"] {
            assert_eq!(meanings(&files, module, "disk::erase"), (vec!["std::disk::erase".to_string()], false), "{module}");
            assert_eq!(meanings(&files, module, "open"), (vec!["std::disk::open".to_string()], false), "{module}");
            assert_eq!(meanings(&files, module, "only_here"), (Vec::new(), true), "{module}");
        }
    }

    /// A std module and a module of the program with one name are both kept, a std glob brings in what std declares, and a
    /// name that nothing has is still looked for in the glob, so that the path is reported.
    #[test]
    fn a_name_has_all_its_meanings_and_no_others() {
        let program = files(&[
            ("", "mod own\nmod user\nuse crate::own::disk\nuse std::disk\nuse crate::user::*\n"),
            ("own", "pub mod disk {\n    pub fn open() -> int { 1 }\n    pub fn erase() -> int { 1 }\n}\n"),
            ("user", "use std::disk::*\nuse crate::own::*\npub struct Card { n: int }\n"),
        ]);
        let none = Vec::<String>::new;
        assert_eq!(meanings(&program, "", "disk::erase"), (vec!["std::disk::erase".to_string()], true));
        assert_eq!(meanings(&program, "", "Card"), (none(), true));
        assert_eq!(meanings(&program, "", "Handle"), (vec!["std::disk::Handle".to_string()], false));
        assert_eq!(meanings(&program, "", "Missing"), (vec!["std::disk::Missing".to_string()], false));
        assert_eq!(meanings(&program, "", "crate::user"), (none(), true));
    }

    /// The path of a glob can start with a name that another glob brings in. Until that is known it is not taken for a
    /// crate, which could have every name.
    #[test]
    fn a_glob_whose_path_comes_in_through_a_glob_is_followed() {
        let program = files(&[
            ("", "mod a\nmod b\nuse b::*\nuse inner::*\n"),
            ("a", "pub mod inner {\n    pub use std::disk\n}\n"),
            ("b", "use crate::a::*\n"),
        ]);
        assert_eq!(meanings(&program, "", "disk::erase"), (vec!["std::disk::erase".to_string()], false));
    }

    /// A crate that the manifest names may have any name, also where its glob stands in another module: nothing is claimed
    /// for the std glob beside it but what std declares.
    #[test]
    fn a_glob_of_another_crate_may_have_the_name() {
        let program = files(&[("", "mod a\nuse a::*\n"), ("a", "use helper::*\nuse std::disk::*\n")]);
        for module in ["", "a"] {
            assert_eq!(meanings(&program, module, "Missing"), (vec!["helper".to_string()], false), "{module}");
            assert_eq!(meanings(&program, module, "Handle"), (vec!["std::disk::Handle".to_string()], false), "{module}");
        }
        let program = files(&[("", "use nobody::*\nuse std::disk::*\n")]);
        let (outside, _) = meanings(&program, "", "Missing");
        assert!(outside.contains(&"std::disk::Missing".to_string()), "a crate that nothing names hides nothing: {outside:?}");
    }
}
