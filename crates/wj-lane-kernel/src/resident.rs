//! The resident-buffer state manager: a mirror table, device epochs, an LRU inside a byte budget, a release queue and
//! a read-coalescing plan. It is state only. Device work goes through [`ResidentDevice`].
//!
//! Section numbers are those of the design `interp-offload-residency-readback.md`.
//!
//! - A mirror is a device copy of a host buffer. The host copy is authoritative, so a mirror can be dropped at any
//!   moment with no data loss (2.1).
//! - Entries are keyed by the caller's identity for a buffer and carry the caller's validity token. The caller says
//!   whether a recorded token is still good: the interpreter compares write generations, compiled code asks whether the
//!   span is still open (2.2, 5). The manager never looks inside a token.
//! - Device names come from one counter and are never reused (2.8).
//! - A change of device epoch kills every mirror at once. Nothing is retried and the dead names are not released one by
//!   one (2.6, 2.7, 2.9).
//! - The bytes of the mirrors never exceed the budget. The least recently used unpinned mirror goes first (3.7).
//! - A dropped or evicted name is queued and leaves in one batched release. Drain the queue
//!   ([`Resident::flush_releases`]) before uploading, or the device briefly holds more than the budget (2.5).
//!
//! Planned, not here yet: device-authoritative bodies and their checkpoint on eviction (3.1, 3.7), the lineage and its
//! replay hook (3.5, interpreter only), sampled verification (3.4), and the planner ledger reservation (3.7).

use std::collections::HashMap;
use std::hash::Hash;

/// The element type of a resident buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElemKind {
    F32,
    F64,
    I32,
    U32,
}

/// What a resident buffer holds. `bytes` is what the device counts against its cap, so the caller states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub kind: ElemKind,
    pub len: u64,
    pub bytes: u64,
}

/// The default budget is one part in this many of the device budget: 25% (3.7, decision R-1).
pub const DEFAULT_BUDGET_DIVISOR: u64 = 4;

/// The resident budget in bytes (3.7). `declared` is the project's `[run] gpu_resident_mib` in bytes (the key is
/// planned). `None` means the device reported no budget: residency stays off, whatever was declared.
pub fn resident_budget(device_budget: Option<u64>, declared: Option<u64>) -> Option<u64> {
    let device = device_budget?;
    Some(declared.unwrap_or(device / DEFAULT_BUDGET_DIVISOR))
}

/// One sub-range read of a resident buffer, in elements (3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadRange {
    pub name: u64,
    pub lo: u64,
    pub n: u64,
}

/// The reads to issue for `requests` (3.3): adjacent or overlapping ranges of one name become one read, ranges with a
/// gap between them stay apart, and empty ranges are dropped. The plan is ordered by name, then by start.
pub fn coalesce_reads(requests: &[ReadRange]) -> Vec<ReadRange> {
    let mut sorted: Vec<ReadRange> = requests.iter().copied().filter(|r| r.n > 0).collect();
    sorted.sort_by_key(|r| (r.name, r.lo));
    let mut plan: Vec<ReadRange> = Vec::new();
    for r in sorted {
        if let Some(last) = plan.last_mut() {
            let end = last.lo.saturating_add(last.n);
            if last.name == r.name && r.lo <= end {
                last.n = end.max(r.lo.saturating_add(r.n)) - last.lo;
                continue;
            }
        }
        plan.push(r);
    }
    plan
}

/// The device side of residency (5). The interpreter implements it with its GPU worker client and compiled code over
/// its GPU runtime (both planned). It names no GPU API type (D1).
pub trait ResidentDevice {
    /// A kernel. Opaque here: the shared kernel IR is planned.
    type Kernel;
    /// What a run gives back.
    type Output;
    type Error;

    /// The current device epoch. It changes on device loss, on a timeout that destroyed the device, on an
    /// unrecoverable out of memory and on a worker restart or reconnect (2.6, 2.7).
    fn epoch(&self) -> u64;
    /// Keep `bytes`, elements of `kind`, under `name`. A name already held is replaced.
    fn upload(&mut self, name: u64, kind: ElemKind, bytes: &[u8]) -> Result<(), Self::Error>;
    /// Free `names`, as one job.
    fn release(&mut self, names: &[u64]) -> Result<(), Self::Error>;
    /// The bytes of elements `lo..lo + n` of `name`, moved as bits (3.3).
    fn read(&mut self, name: u64, lo: u64, n: u64) -> Result<Vec<u8>, Self::Error>;
    /// Run `kernel` with the resident buffers `bufs` bound in that order.
    fn run(&mut self, kernel: &Self::Kernel, bufs: &[u64]) -> Result<Self::Output, Self::Error>;
}

/// What [`Resident::lookup`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The mirror is current: bind it by this name.
    Hit(u64),
    /// A mirror exists and its contents are out of date: [`Resident::admit`] the key again and upload.
    Stale,
    /// No mirror: admit and upload.
    Miss,
}

/// The buffer cannot fit: it, plus the pinned mirrors, is over the budget. Run on the CPU; nothing is retried (3.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoRoom;

/// One row of the mirror table, as a caller may see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mirror {
    pub name: u64,
    pub shape: Shape,
    /// The device epoch it was uploaded in.
    pub epoch: u64,
    /// In use by the launch being assembled: never evicted.
    pub pinned: bool,
}

struct Entry<T> {
    mirror: Mirror,
    /// `None` once the contents are known to differ from the host's.
    token: Option<T>,
    last_use: u64,
}

/// The mirror table of one device (2.5). `K` is the caller's identity for a host buffer and `T` its validity token.
pub struct Resident<K, T> {
    entries: HashMap<K, Entry<T>>,
    releases: Vec<u64>,
    budget: u64,
    /// The largest one mirror may be, and the most mirrors: the device's own limits ([`Resident::set_limits`]).
    max_buffer: u64,
    max_entries: usize,
    used: u64,
    epoch: u64,
    last_name: u64,
    clock: u64,
}

impl<K: Clone + Eq + Hash, T> Resident<K, T> {
    /// An empty table with a budget in bytes (see [`resident_budget`]), at the device's current epoch.
    pub fn new(budget: u64, epoch: u64) -> Self {
        Resident {
            entries: HashMap::new(),
            releases: Vec::new(),
            budget,
            max_buffer: u64::MAX,
            max_entries: usize::MAX,
            used: 0,
            epoch,
            last_name: 0,
            clock: 0,
        }
    }

    pub fn budget(&self) -> u64 {
        self.budget
    }

    /// The device's limits beside the budget: no mirror over `max_buffer` bytes, no more than `max_entries` mirrors.
    /// For a table that holds nothing yet; a mirror already held is not evicted by this.
    pub fn set_limits(&mut self, max_buffer: u64, max_entries: usize) {
        self.max_buffer = max_buffer;
        self.max_entries = max_entries;
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The bytes of every mirror in the table.
    pub fn resident_bytes(&self) -> u64 {
        self.used
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn mirror(&self, key: &K) -> Option<Mirror> {
        self.entries.get(key).map(|e| e.mirror)
    }

    /// The held names, least recently used first.
    pub fn lru_names(&self) -> Vec<u64> {
        let mut order: Vec<(u64, u64)> = self
            .entries
            .values()
            .map(|e| (e.last_use, e.mirror.name))
            .collect();
        order.sort_unstable();
        order.into_iter().map(|(_, name)| name).collect()
    }

    /// Call with the device's epoch before using the table (2.6). On a change, every mirror of another epoch is gone at
    /// once. The release queue is emptied too: those names died with the device, or go with the namespace reset that
    /// the device side sends (2.9).
    pub fn sync_epoch(&mut self, epoch: u64) {
        if epoch == self.epoch {
            return;
        }
        self.epoch = epoch;
        self.entries.retain(|_, e| e.mirror.epoch == epoch);
        self.used = self.entries.values().map(|e| e.mirror.shape.bytes).sum();
        self.releases.clear();
    }

    /// Is there a current mirror of `key`? `still_valid` answers for the token recorded with it (5). A hit counts as a
    /// use; a stale mirror stays where it is until it is uploaded again or evicted (2.5).
    pub fn lookup(&mut self, key: &K, still_valid: impl FnOnce(&T) -> bool) -> Lookup {
        let Some(e) = self.entries.get_mut(key) else {
            return Lookup::Miss;
        };
        let current = e.token.as_ref().is_some_and(still_valid);
        if !current {
            return Lookup::Stale;
        }
        self.clock += 1;
        e.last_use = self.clock;
        Lookup::Hit(e.mirror.name)
    }

    /// Make room for `key` and record its mirror as current under `token`; the caller then uploads under the returned
    /// name. `epoch` is the device's current one and is taken first ([`Resident::sync_epoch`]), so no mirror is
    /// recorded under a dead epoch. A key already held keeps its name and its pin, and the upload replaces the
    /// contents. If the upload fails, [`Resident::release`] the key. On `NoRoom` nothing of this epoch changes.
    pub fn admit(&mut self, epoch: u64, key: K, shape: Shape, token: T) -> Result<u64, NoRoom> {
        self.sync_epoch(epoch);
        let (pinned_bytes, pinned_count) = self
            .entries
            .iter()
            .filter(|(k, e)| e.mirror.pinned && **k != key)
            .fold((0u64, 0usize), |(b, n), (_, e)| {
                (b + e.mirror.shape.bytes, n + 1)
            });
        if shape.bytes > self.max_buffer
            || shape.bytes > self.budget.saturating_sub(pinned_bytes)
            || pinned_count >= self.max_entries
        {
            return Err(NoRoom);
        }
        // out of the table first: what it holds now is replaced, and it must not be evicted to make room for itself
        let old = self.entries.remove(&key).map(|e| e.mirror);
        if let Some(m) = old {
            self.used -= m.shape.bytes;
        }
        self.evict_down_to(self.budget - shape.bytes);
        while self.entries.len() >= self.max_entries && self.evict_oldest() {}
        let name = match old {
            Some(m) => m.name,
            None => {
                self.last_name += 1;
                self.last_name
            }
        };
        let pinned = old.is_some_and(|m| m.pinned);
        let mirror = Mirror {
            name,
            shape,
            epoch: self.epoch,
            pinned,
        };
        self.clock += 1;
        self.used += shape.bytes;
        self.entries.insert(
            key,
            Entry {
                mirror,
                token: Some(token),
                last_use: self.clock,
            },
        );
        Ok(name)
    }

    /// The device and host contents are equal again under `token`, with no upload: the eager commit of a written
    /// buffer (2.5). `false` when there is no mirror.
    pub fn retoken(&mut self, key: &K, token: T) -> bool {
        let Some(e) = self.entries.get_mut(key) else {
            return false;
        };
        e.token = Some(token);
        true
    }

    /// The device contents can no longer be trusted to match the host's (flagged lanes, a restored verdict, a partial
    /// write; 2.5). The next lookup is `Stale` whatever the caller would answer.
    pub fn mark_stale(&mut self, key: &K) {
        if let Some(e) = self.entries.get_mut(key) {
            e.token = None;
        }
    }

    /// Keep the mirror of `key` for the launch being assembled. `false` when there is none.
    pub fn pin(&mut self, key: &K) -> bool {
        let Some(e) = self.entries.get_mut(key) else {
            return false;
        };
        e.mirror.pinned = true;
        true
    }

    /// The launch is over: every mirror may be evicted again.
    pub fn unpin_all(&mut self) {
        self.entries
            .values_mut()
            .for_each(|e| e.mirror.pinned = false);
    }

    /// The host buffer was dropped (or its upload failed): forget the mirror, pinned or not, and queue its name (2.5).
    /// The queued name is good only in this epoch. A release that is never sent, or that fails, is made up for by the
    /// epoch moving (and the namespace reset the device side sends with it), not by queueing the name again.
    pub fn release(&mut self, key: &K) -> bool {
        let Some(e) = self.entries.remove(key) else {
            return false;
        };
        self.used -= e.mirror.shape.bytes;
        self.releases.push(e.mirror.name);
        true
    }

    /// Release the least recently used unpinned mirrors until at most `limit` bytes are held, or only pinned mirrors
    /// are left. After an out-of-memory reply the caller passes half the budget (3.7).
    pub fn evict_down_to(&mut self, limit: u64) {
        while self.used > limit && self.evict_oldest() {}
    }

    /// Release the least recently used unpinned mirror; `false` when every mirror is pinned or there is none.
    fn evict_oldest(&mut self) -> bool {
        let oldest = self
            .entries
            .iter()
            .filter(|(_, e)| !e.mirror.pinned)
            .min_by_key(|(_, e)| e.last_use)
            .map(|(k, _)| k.clone());
        oldest.is_some_and(|key| self.release(&key))
    }

    /// Change the budget, evicting down to it. Refused, with nothing changed, when the pinned mirrors alone are over it.
    pub fn set_budget(&mut self, budget: u64) -> Result<(), NoRoom> {
        let pinned: u64 = self
            .entries
            .values()
            .filter(|e| e.mirror.pinned)
            .map(|e| e.mirror.shape.bytes)
            .sum();
        if pinned > budget {
            return Err(NoRoom);
        }
        self.budget = budget;
        self.evict_down_to(budget);
        Ok(())
    }

    /// The names waiting to be released, in the order they were queued. The queue is left empty.
    pub fn take_releases(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.releases)
    }

    /// Drain the queue into one release job: before each launch's uploads, and at shutdown (2.5). On an error the names
    /// are not queued again, because nothing is retried: the device side moves to a new epoch, which resets them.
    pub fn flush_releases<D: ResidentDevice>(&mut self, dev: &mut D) -> Result<(), D::Error> {
        self.sync_epoch(dev.epoch());
        let names = self.take_releases();
        if names.is_empty() {
            return Ok(());
        }
        dev.release(&names)
    }
}
