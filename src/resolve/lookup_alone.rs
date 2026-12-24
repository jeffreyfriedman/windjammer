//! What a walk of its own remembers of its lookups (docs/design/resolve-lookup-memo.md, "Answers that depend on the start").
//!
//! In such a walk a lookup is cut at the lookups that are running, so its answer depends on them, but only on those it
//! reaches. The answer holds again whenever the ones it was cut at are running and none of those it went through is.

use std::collections::HashMap;

use super::lookup::Found;
use super::lookup_walk::Key;

/// The lookups a walk has met, numbered in the order it met them.
#[derive(Default)]
pub(super) struct KeyIds {
    of: HashMap<Key, usize>,
    keys: Vec<Key>,
}

impl KeyIds {
    pub(super) fn of(&mut self, key: &Key) -> usize {
        if let Some(id) = self.of.get(key) {
            return *id;
        }
        let id = self.keys.len();
        self.keys.push(key.clone());
        self.of.insert(key.clone(), id);
        id
    }

    pub(super) fn key(&self, id: usize) -> &Key {
        &self.keys[id]
    }

    pub(super) fn keys_in<'s>(&'s self, set: &'s KeySet) -> impl Iterator<Item = &'s Key> {
        (0..self.keys.len())
            .filter(|id| set.contains(*id))
            .map(|id| &self.keys[id])
    }
}

/// A set of numbered lookups, one bit each.
#[derive(Default, Clone)]
pub(super) struct KeySet(Vec<u64>);

const BITS: usize = u64::BITS as usize;

impl KeySet {
    pub(super) fn insert(&mut self, id: usize) {
        if self.0.len() <= id / BITS {
            self.0.resize(id / BITS + 1, 0);
        }
        self.0[id / BITS] |= 1 << (id % BITS);
    }

    pub(super) fn contains(&self, id: usize) -> bool {
        self.0
            .get(id / BITS)
            .is_some_and(|w| w & (1 << (id % BITS)) != 0)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.iter().all(|w| *w == 0)
    }

    pub(super) fn add_all(&mut self, other: &KeySet) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        for (w, o) in self.0.iter_mut().zip(&other.0) {
            *w |= o;
        }
    }

    fn without(&self, other: &KeySet) -> KeySet {
        let others = other.0.iter().chain(std::iter::repeat(&0));
        KeySet(self.0.iter().zip(others).map(|(w, o)| w & !o).collect())
    }

    fn has_all(&self, other: &KeySet) -> bool {
        other.without(self).is_empty()
    }

    fn has_none(&self, other: &KeySet) -> bool {
        self.0.iter().zip(&other.0).all(|(w, o)| w & o == 0)
    }
}

impl FromIterator<usize> for KeySet {
    fn from_iter<I: IntoIterator<Item = usize>>(ids: I) -> KeySet {
        let mut set = KeySet::default();
        ids.into_iter().for_each(|id| set.insert(id));
        set
    }
}

/// An answer, the running lookups it was cut at and the lookups it went through.
pub(super) struct OwnAnswer {
    pub(super) found: Vec<Found>,
    pub(super) cut_at: KeySet,
    pub(super) through: KeySet,
}

/// The answers one walk has found, for each lookup.
#[derive(Default)]
pub(super) struct OwnAnswers(HashMap<usize, Vec<OwnAnswer>>);

impl OwnAnswers {
    /// The answer of lookup `id` when it was asked under the same circumstances before.
    pub(super) fn recall(&self, id: usize, running: &[usize]) -> Option<&OwnAnswer> {
        let answers = self.0.get(&id)?;
        let running: KeySet = running.iter().copied().collect();
        answers
            .iter()
            .find(|a| running.has_none(&a.through) && running.has_all(&a.cut_at))
    }

    pub(super) fn remember(&mut self, id: usize, found: &[Found], met: &KeySet, cut_at: &KeySet) {
        self.0.entry(id).or_default().push(OwnAnswer {
            found: found.to_vec(),
            // a lookup that ran inside of this one is no condition on what runs outside of it
            cut_at: cut_at.without(met),
            through: met.clone(),
        });
    }
}
