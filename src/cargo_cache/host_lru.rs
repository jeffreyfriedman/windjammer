//! Size ceiling for the interpreter's host caches (`<cache>/host`), least recently used first.
//!
//! The interpreter builds a Rust host for the crates a program calls (`cli::crate_host_build`, keyed by a content
//! hash) and a bridge library for its `extern fn`s (`cli::host_build`). Both are content-addressed and rebuilt on a
//! miss, so every change to a program's surface or a dependency line leaves one more entry behind. This module keeps
//! the whole `host` tree under a ceiling:
//!
//! - every cache hit writes a last-used stamp into the entry ([`touch`]); a build writes it too;
//! - after a build, and on `wj cache prune`, entries are evicted oldest stamp first until the tree fits ([`enforce`]);
//! - evicting a crate host also removes its per-key units from the shared `crates-target` (`<key>`, `<key>-<hash>`,
//!   `<key>.d` in each profile directory), which is where most of the bytes are;
//! - an entry a live build holds is never evicted ([`hold`], the shared lock of `active.rs`: one portable std file
//!   lock on every OS, released with the process).
//!
//! The ceiling is `WJ_HOST_CACHE_MAX_GIB` (default [`DEFAULT_MAX_GIB`]); the variable is read through
//! `compiler_config::env_value`, the one gateway to the environment. Entries are rebuilt on demand, so eviction
//! costs a rebuild and never a wrong answer.

use super::{active, dir_size, format_size, PruneReport};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// File in an entry holding the time of its last use, in seconds since the Unix epoch.
pub const STAMP: &str = ".wj-last-used";
/// Default ceiling for the whole `host` tree.
pub const DEFAULT_MAX_GIB: u64 = 5;
const ENV_MAX_GIB: &str = "WJ_HOST_CACHE_MAX_GIB";
const GIB: u64 = 1_073_741_824;

/// `<cache>/host`: crate hosts under `crates/<key>`, the shared `crates-target`, and `wj_host_<hash>` bridges.
pub fn host_root() -> PathBuf {
    super::cache_root().join("host")
}

/// The configured ceiling in bytes (`WJ_HOST_CACHE_MAX_GIB`, a whole number of GiB; unparsable means the default).
pub fn max_bytes() -> u64 {
    crate::compiler_config::env_value(ENV_MAX_GIB)
        .and_then(|v| v.into_string().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_MAX_GIB)
        .saturating_mul(GIB)
}

/// Hold `entry` for a build or a run: [`enforce`] skips it until the returned lock is dropped or the process ends.
pub fn hold(entry: &Path) -> Option<active::TreeLock> {
    active::hold_path(entry)
}

/// Record a use of `entry` now (a cache hit, or the build that made it).
pub fn touch(entry: &Path) {
    touch_at(entry, SystemTime::now());
}

fn touch_at(entry: &Path, when: SystemTime) {
    let secs = when.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // best effort: a read-only cache must not fail a run that already has its host
    let _ = fs::write(entry.join(STAMP), secs.to_string());
}

/// When `entry` was last used: its stamp, else the directory's own modification time.
fn last_used(entry: &Path) -> SystemTime {
    let stamped = fs::read_to_string(entry.join(STAMP)).ok().and_then(|s| s.trim().parse::<u64>().ok());
    match stamped {
        Some(secs) => UNIX_EPOCH + Duration::from_secs(secs),
        None => fs::metadata(entry).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH),
    }
}

/// One evictable entry of the host tree.
struct Entry {
    dir: PathBuf,
    used: SystemTime,
    bytes: u64,
    /// The cargo-target paths that belong to this entry alone (crate hosts only).
    target_paths: Vec<PathBuf>,
}

fn is_crate_key(name: &str) -> bool {
    name.starts_with("wj_crate_host_")
}

/// Paths in the shared target that only the host `key` owns: `<key>`, `<key>.*` and `<key>-*` in each profile
/// directory and in its `.fingerprint`, `build`, `deps` and `incremental` subdirectories.
fn key_paths(target: &Path, key: &str) -> Vec<PathBuf> {
    let dash = format!("{key}-");
    let dot = format!("{key}.");
    let owned = |name: &str| name == key || name.starts_with(&dash) || name.starts_with(&dot);
    let mut out = Vec::new();
    let Ok(profiles) = fs::read_dir(target) else { return out };
    for profile in profiles.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        for dir in std::iter::once(profile.clone()).chain([".fingerprint", "build", "deps", "incremental"].iter().map(|s| profile.join(s))) {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            out.extend(rd.flatten().filter(|e| owned(&e.file_name().to_string_lossy())).map(|e| e.path()));
        }
    }
    out
}

fn path_bytes(p: &Path) -> u64 {
    if p.is_dir() { dir_size(p) } else { fs::metadata(p).map(|m| m.len()).unwrap_or(0) }
}

fn remove(p: &Path) -> bool {
    let r = if p.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) };
    r.is_ok() || !p.exists()
}

fn entries_of(host: &Path) -> Vec<Entry> {
    let target = host.join("crates-target");
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(host.join("crates")) {
        dirs.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    }
    if let Ok(rd) = fs::read_dir(host) {
        dirs.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("wj_host_"))));
    }
    dirs.into_iter()
        .map(|dir| {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let target_paths = if is_crate_key(&name) { key_paths(&target, &name) } else { Vec::new() };
            let bytes = dir_size(&dir) + target_paths.iter().map(|p| path_bytes(p)).sum::<u64>();
            Entry { used: last_used(&dir), dir, bytes, target_paths }
        })
        .collect()
}

/// May `entry` be evicted now? Not while a build or run holds it.
fn evictable(entry: &Entry) -> bool {
    !active::held(&entry.dir)
}

/// Evict least recently used entries of the host tree at `host` until it fits in `ceiling` bytes. Returns bytes freed.
/// A held entry is skipped; when the tree is still over the ceiling afterwards (held entries, or the shared
/// dependency units of `crates-target`, which belong to no single entry) one message line says so.
pub fn enforce_in(host: &Path, ceiling: u64, report: &mut PruneReport) -> u64 {
    let total = dir_size(host);
    if total <= ceiling {
        return 0;
    }
    let mut entries = entries_of(host);
    entries.sort_by(|a, b| a.used.cmp(&b.used).then_with(|| a.dir.cmp(&b.dir)));
    let (mut excess, mut freed, mut evicted) = (total - ceiling, 0u64, 0usize);
    for e in entries {
        if excess == 0 {
            break;
        }
        if !evictable(&e) {
            continue;
        }
        // the entry first: an interrupted eviction leaves target leftovers cargo ignores, never an entry without its files
        if !remove(&e.dir) {
            continue;
        }
        report.removed_paths.push(e.dir.clone());
        for p in &e.target_paths {
            remove(p);
        }
        freed += e.bytes;
        excess = excess.saturating_sub(e.bytes);
        evicted += 1;
    }
    if evicted > 0 {
        report.messages.push(format!("Host cache over {}: evicted {evicted} least recently used host(s), freed {}", format_size(ceiling), format_size(freed)));
    }
    if excess > 0 {
        report.messages.push(format!("{} is still {} over the host cache ceiling ({}): the rest is in use or shared", host.display(), format_size(excess), format_size(ceiling)));
    }
    freed
}

/// [`enforce_in`] on the real host tree with the configured ceiling.
pub fn enforce(report: &mut PruneReport) -> u64 {
    enforce_in(&host_root(), max_bytes(), report)
}
