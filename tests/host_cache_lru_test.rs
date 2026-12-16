//! The interpreter's host caches (`<cache>/host`) are content-addressed and rebuilt on a miss, so they only grow
//! (58 GB in one week, t-3ef8db). `cargo_cache::host_lru` keeps the tree under a ceiling: least recently used
//! entries are evicted first, with their per-key units in the shared `crates-target`, and an entry a live build
//! holds is never evicted.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windjammer::cargo_cache::{host_lru, PruneReport};

const MIB: usize = 1024 * 1024;

fn write(p: &Path, len: usize) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, vec![1u8; len]).unwrap();
}

fn key(n: u64) -> String {
    format!("wj_crate_host_{n:016x}")
}

/// A crate host entry (1 MiB exe) stamped `days` ago, with its 1 MiB of per-key build output in `crates-target`.
fn crate_host(host: &Path, k: &str, days: u64) -> PathBuf {
    let dir = host.join("crates").join(k);
    write(&dir.join("wj-crate-host"), MIB);
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() - Duration::from_secs(days * 86_400);
    fs::write(dir.join(host_lru::STAMP), secs.as_secs().to_string()).unwrap();
    write(&host.join(format!("crates-target/release/build/{k}/0123456789abcdef/out/o.bin")), MIB - 100);
    fs::write(host.join(format!("crates-target/release/{k}.d")), b"dep-info").unwrap();
    dir
}

fn bridge(host: &Path, name: &str, days: u64) -> PathBuf {
    let dir = host.join(name);
    write(&dir.join("target/release/lib.dylib"), MIB);
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() - Duration::from_secs(days * 86_400);
    fs::write(dir.join(host_lru::STAMP), secs.as_secs().to_string()).unwrap();
    dir
}

fn run(host: &Path, ceiling: usize) -> (u64, PruneReport) {
    let mut report = PruneReport::default();
    let freed = host_lru::enforce_in(host, ceiling as u64, &mut report);
    (freed, report)
}

#[test]
fn an_over_ceiling_host_cache_is_evicted_least_recently_used_first() {
    let s = Scratch::new("host-lru");
    let host = s.path().join("host");
    let (old_bridge, k1, k2, k3, k4) = (bridge(&host, "wj_host_00000000000000aa", 9), key(1), key(2), key(3), key(4));
    crate_host(&host, &k1, 8);
    crate_host(&host, &k2, 7);
    let (d3, d4) = (crate_host(&host, &k3, 6), crate_host(&host, &k4, 5));
    // a dependency unit shared by every host belongs to no entry and stays
    write(&host.join("crates-target/release/build/serde/fedcba9876543210/out/o.bin"), MIB / 2);

    // 1 bridge + 4 x 2 crate-host MiB + 0.5 shared = 9.5 MiB; a 5 MiB ceiling needs 4.5 MiB gone: bridge, k1, k2
    let (freed, report) = run(&host, 5 * MIB);
    assert!(freed >= 4 * MIB as u64, "freed {freed}");
    assert!(!old_bridge.exists(), "the oldest entry goes first");
    assert!(!host.join("crates").join(&k1).exists() && !host.join("crates").join(&k2).exists());
    assert!(d3.is_dir() && d4.is_dir(), "the newer entries stay");
    assert!(report.removed_paths.contains(&old_bridge));

    // the evicted keys' own units in crates-target go with them; the other keys' and the shared unit stay
    let target = host.join("crates-target/release");
    for k in [&k1, &k2] {
        assert!(!target.join("build").join(k).exists(), "{k} build output");
        assert!(!target.join(format!("{k}.d")).exists(), "{k}.d");
    }
    for k in [&k3, &k4] {
        assert!(target.join("build").join(k).is_dir() && target.join(format!("{k}.d")).is_file());
    }
    assert!(target.join("build/serde/fedcba9876543210").is_dir());
}

#[test]
fn a_cache_hit_makes_an_entry_the_newest() {
    let s = Scratch::new("host-lru-hit");
    let host = s.path().join("host");
    let (a, b) = (crate_host(&host, &key(1), 5), crate_host(&host, &key(2), 4));
    host_lru::touch(&a); // used just now: key 2 is now the least recently used
    run(&host, 2 * MIB + MIB / 2);
    assert!(a.is_dir() && !b.exists(), "the touched entry survives, the stale one is evicted");
}

#[test]
fn an_entry_a_live_build_holds_is_never_evicted() {
    let s = Scratch::new("host-lru-held");
    let host = s.path().join("host");
    let oldest = crate_host(&host, &key(1), 30);
    let next = crate_host(&host, &key(2), 20);
    let newest = crate_host(&host, &key(3), 10);
    let guard = host_lru::hold(&oldest);
    assert!(guard.is_some());
    // the oldest is held, so the next oldest goes, then the newer one; the held one alone is still over the ceiling
    let (_, report) = run(&host, MIB);
    assert!(oldest.is_dir(), "a held entry stays however old it is");
    assert!(!next.exists() && !newest.exists());
    assert!(report.messages.iter().any(|m| m.contains("still")), "{:?}", report.messages);
    drop(guard);
    run(&host, MIB);
    assert!(!oldest.exists(), "released, it is an ordinary old entry again");
}

#[test]
fn a_cache_under_the_ceiling_is_left_alone() {
    let s = Scratch::new("host-lru-under");
    let host = s.path().join("host");
    let e = crate_host(&host, &key(1), 90);
    let (freed, report) = run(&host, 64 * MIB);
    assert_eq!(freed, 0);
    assert!(e.is_dir() && report.messages.is_empty());
}
