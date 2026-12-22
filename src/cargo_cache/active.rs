//! Which cargo target trees a build is using right now, so automatic pruning never deletes under it.
//!
//! A build holds a shared `flock` on `<tree>/.wj-active.lock` for the length of its cargo run ([`hold`]); the lock
//! goes away with the process, even when it is killed. A prune asks for an exclusive lock without waiting
//! ([`held`]): if it cannot get one, some build holds the tree. Builds that do not go through `wj` (a plain
//! `cargo build` with the shared `CARGO_TARGET_DIR`) hold no lock, so a prune also leaves anything written within
//! [`RECENT`] alone.

use super::TargetKind;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Anything modified more recently than this may belong to a running build.
pub const RECENT: Duration = Duration::from_secs(60 * 60);

const LOCK_FILE: &str = ".wj-active.lock";
const BUILD_LOCK_FILE: &str = ".wj-build.lock";

/// Open a lock file the way every OS can lock it. Windows `LockFileEx` needs read or write access on the handle, and
/// an append-only handle has neither (`Access is denied`, os error 5, t-0f10f1); `flock` on Unix takes any handle.
/// Read plus append works on both and never truncates.
fn lock_file(path: &Path, create: bool) -> std::io::Result<File> {
    File::options()
        .read(true)
        .append(true)
        .create(create)
        .open(path)
}

/// One cargo run owning a target tree from its first compile to its last test; released when dropped (or when the
/// process ends, even when killed).
#[must_use = "the tree is serialized only while this value lives"]
pub struct BuildLock {
    _file: File,
}

/// Wait until no other process is running a build-and-test cycle in the tree at `tree`, then own it.
///
/// Cargo's own build-directory lock covers compiling only; it is released before the unit tests and the doc tests
/// start. Those steps link against artifacts in `<tree>/debug/build/<pkg>/<hash>/out/`, and every generated test crate
/// shares the hash of its `windjammer-runtime` copy, so a second cargo that finds the unit stale rebuilds it, deleting
/// the rlib the first one's `rustdoc --test` is about to name (`error: extern location for windjammer_runtime does
/// not exist`). Owning the tree from the first compile to the last test step makes that impossible; the compile
/// phase was already serialized by cargo, so only test execution loses its overlap.
///
/// Fails (naming the lock path and the OS error) when the lock file cannot be opened or locked: the caller must not
/// run cargo unserialized.
pub fn serialize_builds(tree: &Path) -> Result<BuildLock, String> {
    let path = tree.join(BUILD_LOCK_FILE);
    let fail = |what: &str, e: std::io::Error| {
        format!("cannot {what} the build lock {}: {e}", path.display())
    };
    fs::create_dir_all(tree).map_err(|e| fail("create the directory of", e))?;
    let file = lock_file(&path, true).map_err(|e| fail("open", e))?;
    file.lock().map_err(|e| fail("lock", e))?;
    Ok(BuildLock { _file: file })
}

/// Both holds a `wj test` run keeps on its verify tree, taken in the one order that is safe.
#[must_use = "the tree is owned only while this value lives"]
pub struct OwnedTree {
    // fields drop in order: the build lock goes first, the hold last
    _build: BuildLock,
    _active: TreeLock,
}

/// Own the verify tree at `tree` for a cargo run. The `.wj-active` hold comes first (and the caller's own `reclaim`
/// after both), so no prune can delete the tree, and the build lock inside it, from under the run; [`held`] also
/// counts a locked `.wj-build.lock`, so a prune never removes a tree whose build lock is held either.
pub fn own_tree(tree: &Path) -> Result<OwnedTree, String> {
    let active = hold_path(tree).ok_or_else(|| {
        format!(
            "cannot hold the target tree {} (lock {})",
            tree.display(),
            tree.join(LOCK_FILE).display()
        )
    })?;
    let build = serialize_builds(tree)?;
    Ok(OwnedTree {
        _build: build,
        _active: active,
    })
}

/// A tree held by a build; released when dropped (or when the process ends).
#[must_use = "the tree is held only while this value lives"]
pub struct TreeLock {
    _file: File,
}

/// Hold the target tree of `kind` for a build.
pub fn hold(kind: TargetKind) -> Option<TreeLock> {
    hold_path(&super::target_dir(kind))
}

/// Hold the target tree at `tree` for a build.
pub fn hold_path(tree: &Path) -> Option<TreeLock> {
    fs::create_dir_all(tree).ok()?;
    use std::io::Write;
    let mut file = lock_file(&tree.join(LOCK_FILE), true).ok()?;
    // name this holder, so a refused `wj clean --all` can say whose build it is (one pid line per holder)
    let mut named = false;
    // nobody holds the tree (an exclusive probe succeeds): drop the pids of earlier, finished holders, and name this
    // one while the lock is still exclusive: Windows locks are mandatory, so nobody, this holder included, can write
    // the file under a shared lock (t-bdc43d)
    if file.try_lock().is_ok() {
        let _ = file.set_len(0);
        named = writeln!(file, "{}", std::process::id()).is_ok();
        let _ = file.unlock();
    }
    // shared with every other holder; waits only for a pruner's momentary exclusive probe
    file.lock_shared().ok()?;
    if !named {
        // other holders share the tree: Unix writes the line; Windows refuses (lock violation), and `holder` then
        // names an earlier holder that still shares it
        let _ = writeln!(file, "{}", std::process::id());
    }
    Some(TreeLock { _file: file })
}

/// The pid of a live build that holds the target tree at `tree` (or one directly inside it), if any.
pub fn holder(tree: &Path) -> Option<u32> {
    if !held(tree) {
        return None;
    }
    let mut trees: Vec<PathBuf> = vec![tree.to_path_buf()];
    if let Ok(rd) = fs::read_dir(tree) {
        trees.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    }
    let named = trees.iter().filter_map(|t| fs::read_to_string(t.join(LOCK_FILE)).ok()).flat_map(|text| {
        text.lines().filter_map(|l| l.trim().parse::<u32>().ok()).collect::<Vec<_>>()
    });
    // the holder's pid when a recorded one is still alive; pid 0 means "held, holder not named" (a build by an older wj)
    Some(named.filter(|p| pid_alive(*p)).next_back().unwrap_or(0))
}

/// Refuse (or, with `wait`, wait) while a build holds any of `trees`: a destructive command must never delete
/// the target tree under a running cargo. `what` names the command in the error.
pub fn require_free(trees: &[PathBuf], wait: bool) -> Result<(), String> {
    loop {
        let busy = trees.iter().find_map(|t| holder(t));
        let Some(pid) = busy else { return Ok(()) };
        if !wait {
            let who = if pid == 0 { String::new() } else { format!(" (pid {pid})") };
            return Err(format!("a build is using the shared cache{who}: finish it or run with --wait"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only probes for existence.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    true
}

/// Is `tree` (or a target tree directly inside it, such as `shared` / `verify` under the cache's
/// `cargo-target`) held by a build?
pub fn held(tree: &Path) -> bool {
    let mut trees: Vec<PathBuf> = vec![tree.to_path_buf()];
    if let Ok(rd) = fs::read_dir(tree) {
        trees.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    }
    // a tree is held by a build (`.wj-active.lock`, shared) or by a `wj test` run that owns it (`.wj-build.lock`,
    // exclusive): an exclusive lock we can take means nobody holds the file
    trees.iter().any(|t| {
        [LOCK_FILE, BUILD_LOCK_FILE].iter().any(|name| {
            let Ok(file) = lock_file(&t.join(name), false) else {
                return false;
            };
            !probe_free(&file)
        })
    })
}

/// The newest modification time of a file under `path` (or of `path` itself when it is a file). Directory times
/// and the lock and marker files are left out: creating a lock file touches its directory without any build output changing.
pub fn newest_mtime(path: &Path) -> Option<SystemTime> {
    if path.is_file() {
        return fs::metadata(path).and_then(|m| m.modified()).ok();
    }
    let mut newest = None;
    if let Ok(rd) = fs::read_dir(path) {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name();
            if name == LOCK_FILE || name == BUILD_LOCK_FILE || name == super::evict::MARKER {
                continue;
            }
            let t = if p.is_dir() { newest_mtime(&p) } else { e.metadata().and_then(|m| m.modified()).ok() };
            newest = newest.max(t);
        }
    }
    newest
}

/// Was `t` within [`RECENT`] of now?
pub fn is_recent(t: Option<SystemTime>) -> bool {
    t.and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age < RECENT)
}

/// May a prune delete `path` (a whole tree or a directory in one)? Not while a build holds the tree it belongs to,
/// and not when anything in it is recent.
pub fn may_delete(tree: &Path, path: &Path) -> bool {
    !held(tree) && !is_recent(newest_mtime(path))
}

/// Does nobody hold `file`? An exclusive lock we can take without waiting proves it; it is given back at once.
/// Std's advisory file locks (`flock` on Unix, `LockFileEx` on Windows) behave the same on every OS.
fn probe_free(file: &File) -> bool {
    if file.try_lock().is_err() {
        return false;
    }
    let _ = file.unlock();
    true
}
