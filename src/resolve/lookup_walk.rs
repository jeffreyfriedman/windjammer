//! One walk of [`Collected::lookup_in_module`] and the answers it keeps (docs/design/resolve-lookup-memo.md).
//!
//! Modules can import each other in a cycle, so a lookup can need its own answer. The lookups of one cycle are answered
//! together: the first of them to start (the *head*) is run again, each time assuming the answers of the run before,
//! until a run gives the answers it assumed. Then every lookup of the cycle is kept.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::collect::Collected;
use super::def::DefId;
use super::lookup::{distinct, Found, Ns};
use super::lookup_alone::{KeyIds, KeySet, OwnAnswers};

/// What is looked up: a name in a module's scope, in a namespace.
pub(super) type Key = (DefId, String, Ns);

const NO_CUT: usize = usize::MAX;

/// How many lookups a walk of [`Sharing::Alone`] may run. What it runs can double with each lookup a cycle has, so past
/// this the answer the cycle settled on is taken (docs/design/resolve-lookup-memo.md, "The limit").
const ALONE_LIMIT: usize = 1000;

/// How much of what a walk finds is shared with other lookups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Sharing {
    /// The answers of a cycle are found together and kept together.
    #[default]
    Cycles,
    /// Each lookup is answered from where the walk started. Only answers that needed no cut are kept, and the walk
    /// remembers the others for itself ([`OwnAnswers`]).
    Alone,
    /// Nothing is kept or read: the reference the tests compare with.
    #[cfg(test)]
    Nothing,
}

/// The state of one walk.
#[derive(Default)]
pub(crate) struct Walk {
    sharing: Sharing,
    /// The numbers this walk gave the lookups it met.
    ids: KeyIds,
    /// The lookups that are running, the outermost first.
    running: Vec<usize>,
    /// The lowest position in `running` that a lookup finished since the present one started was cut at.
    cut: usize,
    /// Lookups that are finished but belong to a cycle whose head is still running, in the order they finished, with the
    /// position they were cut at.
    waiting: Vec<Key>,
    waiting_answers: HashMap<Key, (Vec<Found>, usize)>,
    /// What the present run of a cycle assumes its lookups answer, with the position of the cycle's head. A lookup that is
    /// not here is assumed to find nothing.
    assumed: HashMap<Key, (Vec<Found>, usize)>,
    /// A path was resolved through a name whose answer is part of the cycle. Unlike a glob, which adds what it finds, a
    /// path that finds something decides what is looked at next, so the answer can depend on where the lookup starts.
    leaned: bool,
    /// What the answer under way holds outside of, for [`Kept::own_start`].
    met: KeySet,
    /// The running lookups that a walk of its own was cut at on the way to the answer under way.
    cut_at: KeySet,
    own_answers: OwnAnswers,
    /// The lookups a walk that does not share the answers of its cycles may still run.
    left: usize,
}

impl Walk {
    pub(super) fn new() -> Walk {
        Walk {
            cut: NO_CUT,
            ..Walk::default()
        }
    }

    fn alone() -> Walk {
        Walk {
            sharing: Sharing::Alone,
            left: ALONE_LIMIT,
            ..Walk::new()
        }
    }

    #[cfg(test)]
    pub(super) fn sharing_nothing() -> Walk {
        Walk {
            sharing: Sharing::Nothing,
            left: 20 * ALONE_LIMIT,
            ..Walk::new()
        }
    }

    /// Run `f`, and say whether what it found depends on a lookup that is still running.
    pub(super) fn watch(&mut self, f: impl FnOnce(&mut Walk) -> Vec<Found>) -> (Vec<Found>, bool) {
        let outer_cut = std::mem::replace(&mut self.cut, NO_CUT);
        let found = f(self);
        let in_cycle = self.cut != NO_CUT;
        self.cut = self.cut.min(outer_cut);
        (found, in_cycle)
    }

    pub(super) fn leans_on_itself(&mut self) {
        self.leaned = true;
    }

    fn assumption(&self, key: &Key) -> &[Found] {
        self.assumed
            .get(key)
            .map_or(&[], |(found, _)| found.as_slice())
    }

    /// The answer of a lookup this walk is already inside or has finished without its cycle.
    fn answer_in_cycle(&mut self, key: &Key) -> Option<Vec<Found>> {
        let id = self.ids.of(key);
        if let Some(at) = self.running.iter().position(|r| *r == id) {
            self.cut = self.cut.min(at);
            self.cut_at.insert(id);
            return Some(self.assumption(key).to_vec());
        }
        let (found, at) = self.waiting_answers.get(key)?;
        self.cut = self.cut.min(*at);
        Some(found.clone())
    }

    /// What a walk of its own answered before, when the same lookups were running as far as the answer can tell.
    fn own_answer(&mut self, key: &Key) -> Option<Vec<Found>> {
        let id = self.ids.of(key);
        let answer = self.own_answers.recall(id, &self.running)?;
        let at = self.running.iter().position(|r| answer.cut_at.contains(*r));
        self.cut = self.cut.min(at.unwrap_or(NO_CUT));
        self.cut_at.add_all(&answer.cut_at);
        self.met.add_all(&answer.through);
        Some(answer.found.clone())
    }

    fn remember_own(&mut self, key: &Key, found: &[Found]) {
        if self.sharing == Sharing::Alone && self.left > 0 {
            let id = self.ids.of(key);
            self.own_answers
                .remember(id, found, &self.met, &self.cut_at);
        }
    }

    /// Keep the answer of a lookup until the head of its cycle is done. The lookups that finished inside of it (after the
    /// first `from`) may have been cut at it, so from here on they depend on what it depends on.
    fn wait(&mut self, from: usize, key: Key, found: &[Found], cut: usize) {
        for inner in &self.waiting[from..] {
            if let Some((_, at)) = self.waiting_answers.get_mut(inner) {
                *at = cut.min(*at);
            }
        }
        self.waiting.push(key.clone());
        self.waiting_answers.insert(key, (found.to_vec(), cut));
    }

    /// Take the lookups that finished after the first `from` out of the waiting list.
    fn take_waiting(&mut self, from: usize) -> Vec<(Key, Vec<Found>)> {
        let keys = self.waiting.split_off(from);
        keys.into_iter()
            .filter_map(|k| self.waiting_answers.remove(&k).map(|(found, _)| (k, found)))
            .collect()
    }
}

/// An answer kept for later walks.
struct Kept {
    found: Vec<Found>,
    /// For an answer that depends on where its lookup starts: the lookups it met. Inside one of them it does not hold.
    own_start: Option<Rc<HashSet<Key>>>,
}

/// The answers kept across walks. `explicit_only` is part of the key: it turns the child re-export rule off (ADR-0040).
#[derive(Default)]
pub(crate) struct LookupMemo {
    done: RefCell<HashMap<(Key, bool), Kept>>,
    /// Lookups computed, so not answered from here or from their cycle: the work the ring test bounds.
    pub(super) computed: Cell<u64>,
}

impl LookupMemo {
    pub(super) fn clear(&self) {
        self.done.borrow_mut().clear();
    }
}

fn is_outside(found: &[Found]) -> bool {
    matches!(found.first(), Some(Found::External(_)))
}

/// The same definitions, or both only a name from outside the program. What such a name is called is not compared: a
/// path that went round a cycle repeats the steps of the cycle.
fn same_answer(a: &[Found], b: &[Found]) -> bool {
    (is_outside(a) && is_outside(b)) || (a.len() == b.len() && a.iter().all(|f| b.contains(f)))
}

/// Do two answers for the first name of a path lead to the same place? A path that starts at nothing is outside too.
pub(super) fn same_start(a: &[Found], b: &[Found]) -> bool {
    let outside = |f: &[Found]| f.is_empty() || is_outside(f);
    (outside(a) && outside(b)) || same_answer(a, b)
}

impl<'a> Collected<'a> {
    fn kept(&self, key: &Key, walk: &mut Walk) -> Option<Vec<Found>> {
        let done = self.lookup_memo.done.borrow();
        let kept = done.get(&(key.clone(), self.explicit_only.get()))?;
        if let Some(met) = &kept.own_start {
            if walk
                .running
                .iter()
                .any(|id| met.contains(walk.ids.key(*id)))
            {
                return None;
            }
            for key in met.iter() {
                walk.met.insert(walk.ids.of(key));
            }
        }
        Some(kept.found.clone())
    }

    /// Keep an answer that `walk` found.
    fn keep(&self, key: Key, found: &[Found], walk: &Walk) {
        let own_start =
            (!walk.met.is_empty()).then(|| Rc::new(walk.ids.keys_in(&walk.met).cloned().collect()));
        let kept = Kept {
            found: found.to_vec(),
            own_start,
        };
        self.lookup_memo
            .done
            .borrow_mut()
            .insert((key, self.explicit_only.get()), kept);
    }

    pub(super) fn lookup_in_module(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        walk: &mut Walk,
    ) -> Vec<Found> {
        if let Some(special) = self.special_segment(module, name) {
            return if ns == Ns::Type { special } else { Vec::new() };
        }
        let key = (module, name.to_string(), ns);
        #[cfg(test)]
        if walk.sharing == Sharing::Nothing {
            if walk.running.contains(&walk.ids.of(&key)) || walk.left == 0 {
                return Vec::new();
            }
            return self.run_lookup(&key, walk).0;
        }
        if let Some(found) = self
            .kept(&key, walk)
            .or_else(|| walk.answer_in_cycle(&key))
            .or_else(|| walk.own_answer(&key))
        {
            return found;
        }
        if walk.sharing == Sharing::Alone && walk.left == 0 {
            // stopped: nothing this walk finds from here on may be kept
            walk.cut = 0;
            return Vec::new();
        }
        let outer_cut = std::mem::replace(&mut walk.cut, NO_CUT);
        let outer_met = std::mem::take(&mut walk.met);
        let outer_cut_at = std::mem::take(&mut walk.cut_at);
        let (found, cut) = self.answer_with_its_cycle(key, walk);
        walk.cut = outer_cut.min(cut);
        walk.met.add_all(&outer_met);
        walk.cut_at.add_all(&outer_cut_at);
        found
    }

    /// Run one lookup: its answer, and the lowest position of `running` it was cut at.
    fn run_lookup(&self, key: &Key, walk: &mut Walk) -> (Vec<Found>, usize) {
        let work = &self.lookup_memo.computed;
        work.set(work.get() + 1);
        walk.left = walk.left.saturating_sub(1);
        walk.cut = NO_CUT;
        let id = walk.ids.of(key);
        walk.running.push(id);
        let found = distinct(self.lookup_scope(key.0, &key.1, key.2, walk));
        walk.running.pop();
        if walk.sharing == Sharing::Alone && walk.cut != NO_CUT {
            walk.met.insert(id);
        }
        (found, walk.cut)
    }

    /// Answer `key`. When it heads a cycle, answer the whole cycle. The position returned is the one the answer still
    /// depends on.
    fn answer_with_its_cycle(&self, key: Key, walk: &mut Walk) -> (Vec<Found>, usize) {
        let here = walk.running.len();
        let waiting_before = walk.waiting.len();
        let outer_leaned = std::mem::take(&mut walk.leaned);
        let mut runs = 0;
        let mut own_start = false;
        loop {
            let (found, cut) = self.run_lookup(&key, walk);
            // a lookup that was part of a cycle in one run stays part of it, also when this run took another way
            let cut = walk
                .assumed
                .get(&key)
                .map_or(cut, |(_, head)| cut.min(*head));
            runs += 1;
            if cut != NO_CUT {
                walk.remember_own(&key, &found);
            }
            if cut < here {
                // part of a cycle that an outer lookup heads
                walk.leaned |= outer_leaned;
                if walk.sharing == Sharing::Cycles {
                    walk.wait(waiting_before, key, &found, cut);
                }
                return (found, cut);
            }
            if cut == NO_CUT {
                walk.leaned = outer_leaned;
                self.keep(key, &found, walk);
                return (found, NO_CUT);
            }
            if walk.sharing != Sharing::Cycles {
                walk.leaned = outer_leaned;
                return (found, NO_CUT);
            }
            let mut cycle = walk.take_waiting(waiting_before);
            cycle.push((key.clone(), found));
            own_start |= walk.leaned || self.child_item_in(&cycle);
            let settled = cycle
                .iter()
                .all(|(k, found)| same_answer(walk.assumption(k), found));
            if !settled && runs <= cycle.len() + 1 {
                walk.assumed
                    .extend(cycle.into_iter().map(|(k, found)| (k, (found, here))));
                continue;
            }
            for (k, _) in &cycle {
                walk.assumed.remove(k);
            }
            walk.leaned = outer_leaned;
            if !settled || own_start {
                let mut alone = Walk::alone();
                let found = self.run_lookup(&key, &mut alone).0;
                if alone.left > 0 {
                    self.keep(key, &found, &alone);
                    for met in alone.ids.keys_in(&alone.met) {
                        walk.met.insert(walk.ids.of(met));
                    }
                    return (found, NO_CUT);
                }
            }
            for (k, found) in &cycle {
                self.keep(k.clone(), found, walk);
            }
            let (_, found) = cycle.pop().expect("the head is in its cycle");
            return (found, NO_CUT);
        }
    }

    /// A module re-exports its children's items as a last resort (ADR-0040), when nothing else answers. Inside a cycle
    /// "nothing else" depends on where the lookup starts: the modules that are still running have not answered yet. So
    /// when a module of the cycle has such an item, each lookup of the cycle is walked from its own start.
    fn child_item_in(&self, cycle: &[(Key, Vec<Found>)]) -> bool {
        !self.explicit_only.get()
            && cycle.iter().any(|((module, name, ns), _)| {
                !self.lookup_child_reexports(*module, name, *ns).is_empty()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::resolve::{resolve_program, ParsedFile};

    fn parsed(path: &[&str], src: &str) -> ParsedFile<'static> {
        let mut lexer = Lexer::new(src);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(Parser::new(tokens)));
        let program = Box::leak(Box::new(parser.parse().expect("parse")));
        let p: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        ParsedFile::new(p, format!("{}.wj", path.join("/")).into(), program)
    }

    /// A root that globs `n` modules, each of which globs every other: a lookup of a name that is in none of them
    /// walks every path through the ring unless answers are kept.
    fn ring(n: usize) -> Vec<ParsedFile<'static>> {
        let names: Vec<String> = (0..n).map(|i| format!("m{i}")).collect();
        let mut root = String::new();
        for m in &names {
            root.push_str(&format!("mod {m}\nuse {m}::*\n"));
        }
        root.push_str("fn main() { let a = only_in_last(); let b = in_nobody() }\n");
        let mut files = vec![parsed(&[], &root)];
        for (i, m) in names.iter().enumerate() {
            let mut src = String::new();
            for (j, o) in names.iter().enumerate() {
                if j != i {
                    src.push_str(&format!("use crate::{o}::*\n"));
                }
            }
            src.push_str(&format!("pub fn f{i}() -> int {{ {i} }}\n"));
            if i + 1 == n {
                src.push_str("pub fn only_in_last() -> int { 1 }\n");
            }
            files.push(parsed(&[m.as_str()], &src));
        }
        files
    }

    // Must-fail: keep only the head of a cycle in `answer_with_its_cycle` and it is 79 lookups, because each module of the
    // ring is answered again; keep nothing at all and it is 1921.
    #[test]
    fn a_ring_of_glob_imports_is_resolved_in_work_bounded_by_its_size() {
        let n = 7;
        let rp = resolve_program(&ring(n));
        let work = rp.collected.lookup_memo.computed.get();
        let bound = (8 * n) as u64;
        assert!(
            work <= bound,
            "{work} lookups computed for a ring of {n} globbing modules (bound {bound})"
        );
        let last = format!("m{}", n - 1);
        assert!(
            rp.collected.lookup(rp.collected.root, "only_in_last", Ns::Value).iter().any(|f| matches!(f, Found::Def(d) if rp.collected.defs.get(*d).path.ends_with(&format!("{last}::only_in_last")))),
            "the name must still resolve through the globs"
        );
    }

    /// A name the first module of a ring imports from the ring by name, or that one of its children has, is answered
    /// from its own start as long as that walk is short. The number of paths must not decide the work here either.
    // Must-fail: take the limit of `Walk::alone` away and neither ring is done in any reasonable time.
    #[test]
    fn a_name_that_depends_on_where_its_lookup_starts_is_bounded_too() {
        let n = 16;
        let globs: String = (1..n).map(|i| format!("use crate::m{i}::*\n")).collect();
        let mut named = ring(n);
        named[1] = parsed(&["m0"], &format!("{globs}use crate::m1::only_in_last\n"));
        let mut child = ring(n);
        child[1] = parsed(&["m0"], &format!("{globs}pub mod kid\n"));
        child.push(parsed(&["m0", "kid"], "pub fn in_nobody() -> int { 1 }\n"));
        for (files, name) in [(named, "only_in_last"), (child, "in_nobody")] {
            let rp = resolve_program(&files);
            let c = &rp.collected;
            for module in c.modules.keys() {
                assert_eq!(
                    c.lookup(*module, name, Ns::Value).len(),
                    1,
                    "`{name}` in {}",
                    c.defs.get(*module).path
                );
            }
            let (work, bound) = (
                c.lookup_memo.computed.get(),
                (4 * ALONE_LIMIT + 40 * n * n) as u64,
            );
            assert!(
                work <= bound,
                "{work} lookups computed for `{name}` (bound {bound})"
            );
        }
    }

    #[test]
    fn an_answer_cut_by_a_cycle_is_not_kept_for_other_callers() {
        // a globs b, b globs a: looking `g` up from `a` must find b's `g`, and from `b` must find it too
        let files = vec![
            parsed(&[], "mod a\nmod b\nfn main() { }\n"),
            parsed(&["a"], "use crate::b::*\npub fn fa() -> int { 1 }\n"),
            parsed(&["b"], "use crate::a::*\npub fn g() -> int { 2 }\n"),
        ];
        let rp = resolve_program(&files);
        let c = &rp.collected;
        let a = c.defs.find_one("a").expect("a");
        let b = c.defs.find_one("b").expect("b");
        assert_eq!(c.lookup(a, "g", Ns::Value).len(), 1);
        assert_eq!(c.lookup(b, "g", Ns::Value).len(), 1);
        assert_eq!(c.lookup(b, "fa", Ns::Value).len(), 1);
        assert_eq!(c.lookup(a, "nope", Ns::Value).len(), 0);
    }

    /// A small deterministic generator (xorshift): the same programs on every run.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % sides as u64) as usize
        }
    }

    const MODULES: [&str; 4] = ["a", "b", "c", "d"];
    const ITEMS: [&str; 5] = ["x", "y", "a", "b", "Z"];

    fn item(dice: &mut Dice) -> String {
        match ITEMS[dice.roll(ITEMS.len())] {
            "Z" => "pub struct Z { n: int }\n".to_string(),
            f => format!("pub fn {f}() -> int {{ 1 }}\n"),
        }
    }

    /// Modules that import each other every way a program can: by glob and by name, from the crate root, from the
    /// parent and by a bare path, some with public child modules. With `outside`, some import from `std` too.
    fn tangle(dice: &mut Dice, outside: bool) -> Vec<ParsedFile<'static>> {
        let n = 2 + dice.roll(MODULES.len() - 1);
        let mut root: String = MODULES[..n]
            .iter()
            .map(|m| format!("pub mod {m}\n"))
            .collect();
        let mut files = Vec::new();
        let imports = |dice: &mut Dice| {
            let mut src = String::new();
            for _ in 0..dice.roll(4) {
                let m = MODULES[dice.roll(n)];
                let name = ITEMS[dice.roll(ITEMS.len())];
                src.push_str(&match dice.roll(if outside { 9 } else { 7 }) {
                    0 | 1 => format!("use crate::{m}::*\n"),
                    2 => format!("use {m}::*\n"),
                    3 => "use super::*\n".to_string(),
                    4 => format!("use crate::{m}::{name}\n"),
                    5 => format!("use {m}::{name} as y\n"),
                    6 => format!("use {m}::k::*\n"),
                    7 => "use std::fs::*\n".to_string(),
                    _ => format!("use std::fs as {name}\n"),
                });
            }
            src
        };
        for m in &MODULES[..n] {
            let mut src = imports(dice);
            if dice.roll(2) == 0 {
                src.push_str(&item(dice));
            }
            if dice.roll(3) == 0 {
                src.push_str("pub mod k\n");
                let child = imports(dice) + &item(dice);
                files.push(parsed(&[m, "k"], &child));
            }
            files.push(parsed(&[m], &src));
        }
        root.push_str(&imports(dice));
        root.push_str("fn main() { }\n");
        files.insert(0, parsed(&[], &root));
        files
    }

    fn texts(files: &[ParsedFile<'static>]) -> String {
        files
            .iter()
            .map(|f| format!("{:?}: {:?}\n", f.module_path, f.program.items))
            .collect()
    }

    fn whole_program(c: &Collected<'_>) -> Vec<(DefId, &'static str, Ns)> {
        let names = || {
            MODULES
                .iter()
                .chain(&ITEMS)
                .chain(&["k", "f", "g", "h", "T", "nobody"])
        };
        let mut asked: Vec<_> = c
            .modules
            .keys()
            .flat_map(|m| names().flat_map(|n| [(*m, *n, Ns::Type), (*m, *n, Ns::Value)]))
            .collect();
        asked.sort_by_key(|(m, n, ns)| (*m, *n, *ns == Ns::Type));
        asked
    }

    /// Every lookup of a program, shared, against the same lookup walked on its own with nothing kept, and against the
    /// shared lookups asked in the opposite order. Returns how many answers were compared and how many walks were too long.
    fn compare_with_walks_of_their_own(
        what: &str,
        files: &[ParsedFile<'static>],
    ) -> (usize, usize) {
        let rp = resolve_program(files);
        let c = &rp.collected;
        let asked = whole_program(c);
        let forward: Vec<_> = asked
            .iter()
            .map(|(m, n, ns)| c.lookup(*m, n, *ns))
            .collect();
        c.lookup_memo.clear();
        let mut backward: Vec<_> = asked
            .iter()
            .rev()
            .map(|(m, n, ns)| c.lookup(*m, n, *ns))
            .collect();
        backward.reverse();
        let (mut compared, mut too_long) = (0, 0);
        for (i, (module, name, ns)) in asked.iter().enumerate() {
            let mut walk = Walk::sharing_nothing();
            let own = c.lookup_in_module(*module, name, *ns, &mut walk);
            if walk.left == 0 {
                too_long += 1;
                continue;
            }
            compared += usize::from(!own.is_empty());
            let (one, other) = (&forward[i], &backward[i]);
            assert!(
                same_answer(one, &own) && same_answer(one, other),
                "{what}, `{name}` ({ns:?}) in {}\nshared {one:?}\nin the other order {other:?}\nalone {own:?}\n{}",
                c.defs.get(*module).path,
                texts(files)
            );
        }
        (compared, too_long)
    }

    #[test]
    fn shared_answers_are_the_answers_of_a_walk_on_its_own() {
        // the first two seeds each found a mistake the other did not
        let programs = [(5, 400, false), (44, 100, false), (7, 200, true)]
            .into_iter()
            .flat_map(|(seed, n, outside)| {
                let mut dice = Dice(seed);
                (0..n).map(move |round| (seed, round, tangle(&mut dice, outside)))
            });
        let (mut compared, mut too_long) = (0, 0);
        for (seed, round, files) in programs {
            let (c, t) =
                compare_with_walks_of_their_own(&format!("seed {seed} round {round}"), &files);
            compared += c;
            too_long += t;
        }
        assert!(
            compared > 50 * too_long,
            "{compared} answers compared, {too_long} were too long to walk alone"
        );
    }

    /// Four programs out of 60,000 made by another generator, each of which found a mistake.
    // Must-fail: take `own_answer` away and the first is red; take `!in_cycle` out of `root_gives_the_same`
    // (lookup.rs) and the second and third are; let the root's answer in `resolve_use_path` lean on nothing and the
    // fourth is.
    const FOUND: [&[(&[&str], &str)]; 4] = [
        &[
            (&[], "mod a\npub mod b\npub mod c\nuse super::*\npub use self::f\npub struct T { n: int }\n"),
            (&["a"], "pub mod x\npub use b::*\nuse x::*\n"),
            (&["b"], "pub mod x\npub use crate::b::x::*\nuse c::g\npub use super::T\n"),
            (&["c"], "pub use x::*\nuse crate::b::x::*\nuse a::*\npub fn f() -> int { 0 }\npub fn g() -> int { 1 }\npub fn h() -> int { 2 }\npub struct T { n: int }\n"),
            (&["a", "x"], "pub use super::x::a as g\npub use b::*\n"),
            (&["b", "x"], "use c::*\npub use b::*\nuse crate::a::x::*\npub fn f() -> int { 0 }\npub fn h() -> int { 2 }\npub struct T { n: int }\n"),
        ],
        &[
            (&[], "pub mod a\npub mod c\npub use super::x::*\nuse c::*\nuse crate::a::x::g\npub fn h() -> int { 2 }\n"),
            (&["a"], "pub mod x\npub mod b\n"),
            (&["c"], "use b::a\npub use super::a as h\nuse a::*\npub fn g() -> int { 1 }\npub fn h() -> int { 2 }\n"),
            (&["a", "x"], "use crate::c::*\npub fn h() -> int { 2 }\n"),
            (&["a", "b"], ""),
        ],
        &[
            (&[], "mod b\npub mod c\npub use b::*\nuse crate::c::*\npub struct T { n: int }\n"),
            (&["b"], "pub mod x\nuse x::T as x\npub use super::*\nuse std::http::*\n"),
            (&["c"], "mod y\npub use self::*\npub fn f() -> int { 0 }\n"),
            (&["b", "x"], "use outer::left::*\npub struct T { n: int }\n"),
            (&["c", "y"], "pub use std::http::a\nuse self::*\npub use outer::left::*\n"),
        ],
        &[
            (&[], "pub mod a\nmod b\nuse std::http::T\nuse crate::b::x::h as x\npub use a::*\npub fn g() -> int { 1 }\npub fn h() -> int { 2 }\n"),
            (&["a"], "mod x\npub use crate::b::x::*\npub fn f() -> int { 0 }\npub struct T { n: int }\n"),
            (&["b"], "pub mod x\nuse super::*\npub struct T { n: int }\n"),
            (&["a", "x"], "pub use super::a::*\n"),
            (&["b", "x"], "pub use b::T\npub use x::*\nuse crate::a::x::*\nfn g() -> int { 1 }\n"),
        ],
    ];

    #[test]
    fn programs_that_once_had_another_answer_when_answers_were_shared() {
        for (i, files) in FOUND.iter().enumerate() {
            let files: Vec<_> = files.iter().map(|(path, src)| parsed(path, src)).collect();
            let (compared, too_long) =
                compare_with_walks_of_their_own(&format!("program {i}"), &files);
            assert!(
                compared > 0 && too_long == 0,
                "program {i}: {compared} answers compared, {too_long} too long"
            );
        }
    }
}
