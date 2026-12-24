//! Gates for the resident-buffer manager: named cases (each the target of a mutation in
//! `scripts/verify-lane-kernel-resident-mutations.sh`) and a random walk checked against a simple reference.

use std::collections::{BTreeSet, HashMap, HashSet};
use wj_lane_kernel::resident::{
    coalesce_reads, resident_budget, ElemKind, Lookup, NoRoom, ReadRange, Resident, ResidentDevice,
    Shape,
};

fn shape(bytes: u64) -> Shape {
    Shape {
        kind: ElemKind::F32,
        len: bytes / 4,
        bytes,
    }
}

fn range(name: u64, lo: u64, n: u64) -> ReadRange {
    ReadRange { name, lo, n }
}

#[test]
fn the_budget_is_a_quarter_unless_declared() {
    let mib = 1 << 20;
    assert_eq!(resident_budget(Some(1024 * mib), None), Some(256 * mib));
    assert_eq!(
        resident_budget(Some(1024 * mib), Some(64 * mib)),
        Some(64 * mib)
    );
    assert_eq!(resident_budget(None, None), None);
    assert_eq!(resident_budget(None, Some(64 * mib)), None);
}

#[test]
fn an_epoch_change_kills_every_mirror() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    let first = r.admit(0, 1, shape(40), 7).unwrap();
    r.admit(0, 2, shape(40), 7).unwrap();
    r.release(&2);
    r.sync_epoch(1);
    assert_eq!(r.lookup(&1, |t| *t == 7), Lookup::Miss);
    assert_eq!((r.len(), r.resident_bytes()), (0, 0));
    assert_eq!(
        r.take_releases(),
        Vec::<u64>::new(),
        "old-epoch names are not released one by one"
    );
    let second = r.admit(1, 1, shape(40), 7).unwrap();
    assert_ne!(first, second, "a name is never reused");
    assert_eq!(r.mirror(&1).map(|m| m.epoch), Some(1));
}

#[test]
fn admit_takes_the_device_epoch() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    r.admit(0, 1, shape(40), 7).unwrap();
    r.admit(0, 2, shape(40), 7).unwrap();
    r.admit(1, 3, shape(40), 7).unwrap();
    assert_eq!(r.epoch(), 1);
    assert_eq!(r.mirror(&3).map(|m| m.epoch), Some(1));
    assert_eq!((r.len(), r.resident_bytes()), (1, 40));
    assert_eq!(r.take_releases(), Vec::<u64>::new());
}

#[test]
fn a_mirror_over_the_largest_buffer_is_refused() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    r.set_limits(40, usize::MAX);
    r.admit(0, 1, shape(40), 0).unwrap();
    assert_eq!(r.admit(0, 2, shape(41), 0), Err(NoRoom));
    assert_eq!((r.len(), r.resident_bytes()), (1, 40));
}

#[test]
fn the_mirror_count_stays_within_the_devices() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    r.set_limits(u64::MAX, 2);
    let a = r.admit(0, 1, shape(1), 0).unwrap();
    let b = r.admit(0, 2, shape(1), 0).unwrap();
    let c = r.admit(0, 3, shape(1), 0).unwrap();
    assert_eq!(r.lru_names(), vec![b, c]);
    assert_eq!(r.take_releases(), vec![a]);
    r.pin(&2);
    r.pin(&3);
    assert_eq!(r.admit(0, 4, shape(1), 0), Err(NoRoom));
    assert_eq!(r.admit(0, 3, shape(2), 0), Ok(c), "a held key is not one more");
}

#[test]
fn eviction_takes_the_least_recently_used() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    let a = r.admit(0, 1, shape(40), 0).unwrap();
    let b = r.admit(0, 2, shape(40), 0).unwrap();
    let c = r.admit(0, 3, shape(40), 0).unwrap();
    assert_eq!(r.lru_names(), vec![b, c]);
    assert_eq!(r.take_releases(), vec![a]);
}

#[test]
fn a_hit_refreshes_recency() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    let a = r.admit(0, 1, shape(40), 0).unwrap();
    let b = r.admit(0, 2, shape(40), 0).unwrap();
    assert_eq!(r.lookup(&1, |t| *t == 0), Lookup::Hit(a));
    let c = r.admit(0, 3, shape(40), 0).unwrap();
    assert_eq!(r.lru_names(), vec![a, c]);
    assert_eq!(r.take_releases(), vec![b]);
}

#[test]
fn the_budget_is_exact_to_the_byte() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    r.admit(0, 1, shape(60), 0).unwrap();
    r.admit(0, 2, shape(40), 0).unwrap();
    assert_eq!(
        (r.len(), r.resident_bytes()),
        (2, 100),
        "exactly the budget fits"
    );
    r.admit(0, 3, shape(1), 0).unwrap();
    assert_eq!(
        (r.len(), r.resident_bytes()),
        (2, 41),
        "one byte more evicts"
    );
    assert_eq!(r.admit(0, 4, shape(101), 0), Err(NoRoom));
    assert_eq!(r.resident_bytes(), 41, "a refusal changes nothing");
}

#[test]
fn a_dropped_key_queues_its_name() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    let a = r.admit(0, 1, shape(40), 0).unwrap();
    assert!(r.release(&1));
    assert!(!r.release(&1));
    assert_eq!(r.lookup(&1, |t| *t == 0), Lookup::Miss);
    assert_eq!(r.take_releases(), vec![a]);
    assert_eq!(r.take_releases(), Vec::<u64>::new());
}

#[test]
fn a_stale_token_is_never_a_hit() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    let a = r.admit(0, 1, shape(40), 5).unwrap();
    assert_eq!(r.lookup(&1, |t| *t == 6), Lookup::Stale);
    assert_eq!(
        r.admit(0, 1, shape(40), 6),
        Ok(a),
        "a re-upload keeps the name"
    );
    assert_eq!(r.lookup(&1, |t| *t == 6), Lookup::Hit(a));
    r.mark_stale(&1);
    assert_eq!(r.lookup(&1, |_| true), Lookup::Stale);
    assert!(r.retoken(&1, 7));
    assert_eq!(r.lookup(&1, |t| *t == 7), Lookup::Hit(a));
}

#[test]
fn a_pinned_mirror_is_never_evicted() {
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    let a = r.admit(0, 1, shape(60), 0).unwrap();
    assert!(r.pin(&1));
    let b = r.admit(0, 2, shape(40), 0).unwrap();
    let c = r.admit(0, 3, shape(40), 0).unwrap();
    assert_eq!(r.lru_names(), vec![a, c]);
    assert_eq!(r.take_releases(), vec![b]);
    assert_eq!(r.admit(0, 4, shape(41), 0), Err(NoRoom));
    assert_eq!(r.set_budget(59), Err(NoRoom));
    assert_eq!(r.budget(), 100);
    r.unpin_all();
    assert_eq!(r.set_budget(59), Ok(()));
    assert_eq!(r.lru_names(), vec![c]);
}

#[test]
fn reads_merge_only_when_they_touch() {
    let plan = coalesce_reads(&[
        range(2, 0, 4),
        range(1, 10, 5),
        range(1, 0, 4),
        range(1, 4, 2),  // adjacent to 0..4
        range(1, 12, 1), // inside 10..15
        range(1, 7, 2),  // a gap of one element on both sides
        range(1, 99, 0),
    ]);
    assert_eq!(
        plan,
        vec![
            range(1, 0, 6),
            range(1, 7, 2),
            range(1, 10, 5),
            range(2, 0, 4)
        ]
    );
}

#[derive(Default)]
struct Recorder {
    epoch: u64,
    released: Vec<Vec<u64>>,
}

impl ResidentDevice for Recorder {
    type Kernel = ();
    type Output = ();
    type Error = ();

    fn epoch(&self) -> u64 {
        self.epoch
    }
    fn upload(&mut self, _: u64, _: ElemKind, _: &[u8]) -> Result<(), ()> {
        Ok(())
    }
    fn release(&mut self, names: &[u64]) -> Result<(), ()> {
        self.released.push(names.to_vec());
        Ok(())
    }
    fn read(&mut self, _: u64, _: u64, _: u64) -> Result<Vec<u8>, ()> {
        Ok(Vec::new())
    }
    fn run(&mut self, _: &(), _: &[u64]) -> Result<(), ()> {
        Ok(())
    }
}

#[test]
fn releases_leave_as_one_batch() {
    let mut dev = Recorder::default();
    let mut r: Resident<u32, u64> = Resident::new(100, 0);
    let a = r.admit(0, 1, shape(40), 0).unwrap();
    let b = r.admit(0, 2, shape(40), 0).unwrap();
    r.release(&1);
    r.release(&2);
    r.flush_releases(&mut dev).unwrap();
    r.flush_releases(&mut dev).unwrap();
    assert_eq!(
        dev.released,
        vec![vec![a, b]],
        "one job, and none for an empty queue"
    );
    r.admit(0, 3, shape(40), 0).unwrap();
    r.release(&3);
    dev.epoch = 1;
    r.flush_releases(&mut dev).unwrap();
    assert_eq!(
        dev.released.len(),
        1,
        "a new epoch releases nothing by name"
    );
}

/// xorshift64*: deterministic, so a failure replays.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % n
    }
}

/// The reference: a list in recency order, oldest first.
#[derive(Clone, Copy)]
struct Row {
    key: u64,
    name: u64,
    bytes: u64,
    token: Option<u64>,
    pinned: bool,
}

#[derive(Default)]
struct Reference {
    rows: Vec<Row>,
    releases: Vec<u64>,
    budget: u64,
    last_name: u64,
}

impl Reference {
    fn used(&self) -> u64 {
        self.rows.iter().map(|r| r.bytes).sum()
    }

    fn pinned_except(&self, key: Option<u64>) -> u64 {
        self.rows
            .iter()
            .filter(|r| r.pinned && Some(r.key) != key)
            .map(|r| r.bytes)
            .sum()
    }

    fn position(&self, key: u64) -> Option<usize> {
        self.rows.iter().position(|r| r.key == key)
    }

    fn release(&mut self, key: u64) -> bool {
        let Some(i) = self.position(key) else {
            return false;
        };
        let row = self.rows.remove(i);
        self.releases.push(row.name);
        true
    }

    fn evict_down_to(&mut self, limit: u64) {
        while self.used() > limit {
            let Some(i) = self.rows.iter().position(|r| !r.pinned) else {
                break;
            };
            let row = self.rows.remove(i);
            self.releases.push(row.name);
        }
    }

    fn admit(&mut self, key: u64, bytes: u64, token: u64) -> Result<u64, NoRoom> {
        if bytes + self.pinned_except(Some(key)) > self.budget {
            return Err(NoRoom);
        }
        let old = self.position(key).map(|i| self.rows.remove(i));
        self.evict_down_to(self.budget - bytes);
        let name = match old {
            Some(r) => r.name,
            None => {
                self.last_name += 1;
                self.last_name
            }
        };
        let pinned = old.is_some_and(|r| r.pinned);
        self.rows.push(Row {
            key,
            name,
            bytes,
            token: Some(token),
            pinned,
        });
        Ok(name)
    }

    fn lookup(&mut self, key: u64, gen: u64) -> Lookup {
        let Some(i) = self.position(key) else {
            return Lookup::Miss;
        };
        if self.rows[i].token != Some(gen) {
            return Lookup::Stale;
        }
        let row = self.rows.remove(i);
        self.rows.push(row);
        Lookup::Hit(row.name)
    }
}

/// The elements a set of reads covers.
fn covered(reads: &[ReadRange]) -> BTreeSet<(u64, u64)> {
    reads
        .iter()
        .flat_map(|r| (r.lo..r.lo + r.n).map(move |i| (r.name, i)))
        .collect()
}

#[test]
fn ten_thousand_random_steps_match_the_reference() {
    const KEYS: u64 = 8;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut r: Resident<u64, u64> = Resident::new(100, 0);
    let mut model = Reference {
        budget: 100,
        ..Reference::default()
    };
    let mut gens = [0u64; KEYS as usize];
    let mut epoch = 0;
    let mut epoch_of: HashMap<u64, u64> = HashMap::new();
    let mut released: HashSet<u64> = HashSet::new();
    let (mut hits, mut stale, mut refused, mut evicted, mut bumps) = (0u32, 0u32, 0u32, 0u32, 0u32);

    for step in 0..10_000 {
        let key = rng.below(KEYS);
        let gen = gens[key as usize];
        match rng.below(100) {
            0..=29 => {
                let got = r.lookup(&key, |t| *t == gen);
                if let Lookup::Hit(name) = got {
                    assert_eq!(
                        epoch_of.get(&name),
                        Some(&epoch),
                        "step {step}: a mirror of an old epoch was valid"
                    );
                    assert!(
                        !released.contains(&name),
                        "step {step}: released name {name} returned"
                    );
                    hits += 1;
                }
                stale += u32::from(got == Lookup::Stale);
                assert_eq!(got, model.lookup(key, gen), "step {step}: lookup of {key}");
            }
            30..=54 => {
                let bytes = 1 + rng.below(40);
                let before = model.releases.len();
                let got = r.admit(epoch, key, shape(bytes), gen);
                assert_eq!(
                    got,
                    model.admit(key, bytes, gen),
                    "step {step}: admit of {key}, {bytes} bytes"
                );
                match got {
                    Ok(name) => {
                        assert!(
                            !released.contains(&name),
                            "step {step}: released name {name} reused"
                        );
                        epoch_of.insert(name, epoch);
                    }
                    Err(NoRoom) => refused += 1,
                }
                evicted += u32::from(model.releases.len() > before);
            }
            55..=62 => gens[key as usize] += 1,
            63..=65 => {
                r.mark_stale(&key);
                if let Some(i) = model.position(key) {
                    model.rows[i].token = None;
                }
            }
            66..=68 => {
                let had = model.position(key);
                assert_eq!(r.retoken(&key, gen), had.is_some(), "step {step}: retoken");
                if let Some(i) = had {
                    model.rows[i].token = Some(gen);
                }
            }
            69..=75 => assert_eq!(r.release(&key), model.release(key), "step {step}: release"),
            76..=81 => {
                let had = model.position(key);
                assert_eq!(r.pin(&key), had.is_some(), "step {step}: pin");
                if let Some(i) = had {
                    model.rows[i].pinned = true;
                }
            }
            82..=85 => {
                r.unpin_all();
                model.rows.iter_mut().for_each(|row| row.pinned = false);
            }
            86..=89 => {
                let budget = rng.below(121);
                let fits = model.pinned_except(None) <= budget;
                assert_eq!(
                    r.set_budget(budget).is_ok(),
                    fits,
                    "step {step}: budget {budget}"
                );
                if fits {
                    model.budget = budget;
                    model.evict_down_to(budget);
                }
            }
            90..=93 => {
                let names = r.take_releases();
                assert_eq!(names, model.releases, "step {step}: release batch");
                model.releases.clear();
                released.extend(names);
            }
            94..=97 => {
                let reads: Vec<ReadRange> = (0..1 + rng.below(6))
                    .map(|_| range(1 + rng.below(3), rng.below(30), rng.below(6)))
                    .collect();
                let plan = coalesce_reads(&reads);
                assert_eq!(
                    covered(&plan),
                    covered(&reads),
                    "step {step}: {reads:?} -> {plan:?}"
                );
                for pair in plan.windows(2) {
                    let apart = pair[0].name < pair[1].name
                        || (pair[0].name == pair[1].name && pair[0].lo + pair[0].n < pair[1].lo);
                    assert!(apart, "step {step}: unmerged or unordered {plan:?}");
                }
            }
            _ => {
                epoch += 1;
                bumps += 1;
                r.sync_epoch(epoch);
                model.rows.clear();
                model.releases.clear();
            }
        }
        assert!(r.resident_bytes() <= r.budget(), "step {step}: over budget");
        assert_eq!(r.budget(), model.budget, "step {step}: budget");
        assert_eq!(
            r.resident_bytes(),
            model.used(),
            "step {step}: resident bytes"
        );
        assert_eq!(r.len(), model.rows.len(), "step {step}: entries");
        let order: Vec<u64> = model.rows.iter().map(|row| row.name).collect();
        assert_eq!(r.lru_names(), order, "step {step}: LRU order");
        assert!(
            order.iter().all(|n| !released.contains(n)),
            "step {step}: a released name is still held"
        );
    }

    // the walk reached the paths it is there to check
    for (what, count) in [
        ("hits", hits),
        ("stale", stale),
        ("refused", refused),
        ("evicted", evicted),
        ("bumps", bumps),
    ] {
        assert!(count > 20, "only {count} {what}");
    }
}
