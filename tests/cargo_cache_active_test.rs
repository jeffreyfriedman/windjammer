//! The shared cargo-target cache is pruned automatically (`cargo_cache::reclaim`, low disk or over budget). A
//! prune must never delete what an active build holds: a build holds its target tree for the length of its cargo
//! run (`cargo_cache::active::hold`), and a prune skips a held tree, and anything modified within the last hour.
//! `wj cache prune --force` (`PruneOptions::force`) still clears everything.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};
use windjammer::cargo_cache::{self, active, PruneOptions, TargetKind};

fn file(p: &Path, len: usize, age: Duration) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, vec![0u8; len]).unwrap();
    let f = fs::File::options().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - age).unwrap();
}

/// A verify tree and a shared tree with incremental state, all old enough to prune.
fn populate(root: &Path) {
    let old = Duration::from_secs(3 * 3600);
    file(&root.join("cargo-target/verify/debug/deps/libx.rlib"), 1024, old);
    file(&root.join("cargo-target/shared/debug/incremental/x-1/s.bin"), 1024, old);
    file(&root.join("cargo-target/shared/release/deps/liby.rlib"), 1024, old);
}

fn aggressive(force: bool) -> PruneOptions {
    PruneOptions { aggressive: true, auto_low_disk: true, force, ..PruneOptions::default() }
}

/// The prune reads its cache root from `WJ_CARGO_TARGET_ROOT`, and it must be an empty private root (the test force-prunes
/// it). Setting that variable here would move every other test's builds into this small scratch, so the body runs in a
/// child process that alone sees it.
#[test]
fn a_prune_skips_trees_that_builds_hold_and_recent_files() {
    let scr = Scratch::new("cache-active");
    let root = scr.join("root");
    scratch::run_ignored_test_in_child(module_path!(), "prune_guards_body", &[("WJ_CARGO_TARGET_ROOT", root.as_os_str())]);
}

#[test]
#[ignore = "child body of a_prune_skips_trees_that_builds_hold_and_recent_files"]
fn prune_guards_body() {
    if !scratch::in_test_child() {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("WJ_CARGO_TARGET_ROOT").expect("root from the parent"));
    let _ = fs::remove_dir_all(&root);
    let verify = cargo_cache::target_dir(TargetKind::Verify);
    let shared = cargo_cache::target_dir(TargetKind::Shared);

    // two builds running: one on each tree
    populate(&root);
    let a = active::hold(TargetKind::Verify).expect("verify lock");
    let b = active::hold(TargetKind::Shared).expect("shared lock");
    let report = cargo_cache::prune(aggressive(false));
    assert!(verify.join("debug/deps/libx.rlib").exists(), "the held verify tree was deleted: {:?}", report.removed_paths);
    assert!(shared.join("debug/incremental/x-1/s.bin").exists(), "the held shared incremental state was deleted");
    assert!(report.messages.iter().any(|m| m.contains("in use")), "{:?}", report.messages);

    // one build finished: its tree goes, the other stays
    drop(a);
    cargo_cache::prune(aggressive(false));
    assert!(!verify.exists(), "the released verify tree survived");
    assert!(shared.join("debug/incremental/x-1/s.bin").exists(), "the still-held shared tree was pruned");
    drop(b);

    // nothing held, but a file written within the hour: its tree stays
    populate(&root);
    file(&verify.join("debug/deps/libnew.rlib"), 10, Duration::from_secs(60));
    cargo_cache::prune(aggressive(false));
    assert!(verify.join("debug/deps/libnew.rlib").exists(), "a tree written a minute ago was deleted");

    // mutation check: --force ignores both guards and clears what is held
    let held = active::hold(TargetKind::Verify).expect("verify lock");
    cargo_cache::prune(aggressive(true));
    assert!(!verify.join("debug/deps/libx.rlib").exists(), "--force kept a held tree: the guard is not what kept it");
    drop(held);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_size_budget_never_removes_files_of_a_held_tree_or_recent_files() {
    let _scr = Scratch::new("cache-budget");
    let root = _scr.path().to_path_buf();
    let _ = fs::remove_dir_all(&root);
    let tree = root.join("cargo-target/shared");
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join(".wj-cache-root"), b"").unwrap();
    let old = Duration::from_secs(3 * 3600);
    file(&tree.join("release/deps/libold-00000000000000a1.rlib"), 4096, old);
    file(&tree.join("release/.fingerprint/old-00000000000000a1/fingerprint"), 8, old);
    file(&tree.join("release/deps/libfresh-00000000000000a2.rlib"), 4096, Duration::from_secs(60));
    // over a 1-byte budget: only the old unit may go, whole
    let mut report = cargo_cache::PruneReport::default();
    cargo_cache::enforce_size_budget_for_test(&tree, 1, &mut report);
    assert!(!tree.join("release/deps/libold-00000000000000a1.rlib").exists());
    assert!(!tree.join("release/.fingerprint/old-00000000000000a1").exists(), "a unit goes whole, fingerprint too");
    assert!(tree.join("release/deps/libfresh-00000000000000a2.rlib").exists(), "a file written a minute ago was removed");
    // held: nothing goes
    file(&tree.join("release/deps/libold2-00000000000000a3.rlib"), 4096, old);
    let held = active::hold_path(&tree).expect("lock");
    cargo_cache::enforce_size_budget_for_test(&tree, 1, &mut report);
    assert!(tree.join("release/deps/libold2-00000000000000a3.rlib").exists(), "the budget removed a file of a held tree");
    drop(held);
    let _ = fs::remove_dir_all(&root);
}

/// The GPU worker's spool (`<cache root>/gpu-worker`, design `interp-gpu-worker.md` §3.2) is no cache: a forced,
/// aggressive prune of the same root clears the target trees and leaves the spool alone.
#[test]
fn a_prune_leaves_the_gpu_worker_spool() {
    let scr = Scratch::new("cache-spool");
    let root = scr.join("root");
    scratch::run_ignored_test_in_child(module_path!(), "prune_spool_body", &[("WJ_CARGO_TARGET_ROOT", root.as_os_str())]);
}

#[test]
#[ignore = "child body of a_prune_leaves_the_gpu_worker_spool"]
fn prune_spool_body() {
    if !scratch::in_test_child() {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("WJ_CARGO_TARGET_ROOT").expect("root from the parent"));
    let _ = fs::remove_dir_all(&root);
    let old = Duration::from_secs(30 * 24 * 3600);
    populate(&root);
    let spool = root.join("gpu-worker");
    for f in ["status", "worker.lock", "in/c1-1.job", "out/c1-1.res", "ring/c1.bell"] {
        file(&spool.join(f), 16, old);
    }
    cargo_cache::prune(aggressive(true));
    // the prune ran: the target tree it owns is gone
    assert!(!cargo_cache::target_dir(TargetKind::Verify).join("debug/deps/libx.rlib").exists(), "the prune did not run");
    for f in ["status", "worker.lock", "in/c1-1.job", "out/c1-1.res", "ring/c1.bell"] {
        assert!(spool.join(f).exists(), "the prune deleted the spool's {f}");
    }
    let _ = fs::remove_dir_all(&root);
}

/// Two `wj test` runs must not overlap in one verify tree: cargo drops its own lock once compiling is done, and a
/// second cargo then rebuilds (deletes) the runtime rlib the first one's doc tests link. `serialize_builds` makes the
/// second run wait for the first, from its first compile to its last test step, and lets it go once the first ends.
#[test]
fn a_second_build_waits_for_the_first_to_finish_with_the_tree() {
    let scr = Scratch::new("cache-serialize");
    let tree = scr.join("verify");
    let first = active::serialize_builds(&tree).expect("first build owns the tree");
    let (started, started_rx) = std::sync::mpsc::channel();
    let (owned, owned_rx) = std::sync::mpsc::channel();
    let waiter = {
        let tree = tree.clone();
        std::thread::spawn(move || {
            started.send(()).unwrap();
            let second =
                active::serialize_builds(&tree).expect("second build gets the tree in the end");
            owned.send(()).unwrap();
            drop(second);
        })
    };
    started_rx.recv().unwrap();
    assert!(
        owned_rx.recv_timeout(Duration::from_millis(500)).is_err(),
        "second build ran while the first owned the tree"
    );
    drop(first);
    owned_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("second build never got the tree after the first ended");
    waiter.join().unwrap();
    // a prune must not mistake the lock file for build output
    assert!(
        active::newest_mtime(&tree).is_none(),
        "the build lock counts as recent build output"
    );
}

/// A locked `.wj-build.lock` alone makes a tree held, so a prune never removes a tree (and the lock inside it) while
/// a `wj test` run owns it.
#[test]
fn a_locked_build_lock_alone_marks_the_tree_held() {
    let scr = Scratch::new("cache-build-held");
    let tree = scr.join("verify");
    assert!(!active::held(&tree));
    let build = active::serialize_builds(&tree).expect("build lock");
    assert!(
        active::held(&tree),
        "a prune would treat a tree under a held build lock as free"
    );
    drop(build);
    assert!(!active::held(&tree));
}

/// t-0f10f1: both locks open with the access every OS needs. Windows `LockFileEx` refused the append-only handles
/// (os error 5), so `wj test` failed closed on every run and `held` called every tree held. The holder is also named
/// in the lock file on every OS (t-bdc43d): Windows cannot write a file under a shared lock.
#[test]
fn both_locks_work_on_every_os_and_name_the_holder() {
    let scr = Scratch::new("cache-lock-os");
    let tree = scr.join("verify");
    let build = active::serialize_builds(&tree).unwrap_or_else(|e| panic!("build lock: {e}"));
    assert!(
        active::held(&tree),
        "a held build lock must mark the tree held"
    );
    drop(build);
    assert!(
        !active::held(&tree),
        "a released build lock must leave the tree free"
    );
    let hold = active::hold_path(&tree).expect("hold the tree");
    assert!(active::held(&tree), "a held tree must be held");
    let text = fs::read_to_string(tree.join(".wj-active.lock")).expect("read the hold file");
    let me = std::process::id().to_string();
    assert!(
        text.lines().any(|l| l.trim() == me),
        "the hold file does not name this holder ({me}): {text:?}"
    );
    assert_eq!(active::holder(&tree), Some(std::process::id()));
    drop(hold);
    assert!(
        !active::held(&tree),
        "a released hold must leave the tree free"
    );
}

/// Fail closed: a lock that cannot be opened is an error naming the lock path, never a run without the lock.
#[test]
fn a_build_lock_that_cannot_be_opened_is_an_error_naming_the_path() {
    let scr = Scratch::new("cache-build-fail");
    let tree = scr.join("verify");
    // a directory where the lock file belongs: opening it for read and append fails on every OS
    fs::create_dir_all(tree.join(".wj-build.lock")).unwrap();
    let err = active::serialize_builds(&tree)
        .err()
        .expect("must not hand out a lock");
    assert!(
        err.contains(".wj-build.lock"),
        "the error does not name the lock path: {err}"
    );
    assert!(active::own_tree(&tree).is_err());
}

/// The ordering gate. A run owns its verify tree (`own_tree`: hold, then build lock) before its own `reclaim`; an
/// aggressive prune during the held build must leave the tree and the very same lock file in place, so the next run
/// contends on the same lock instead of creating a fresh one. With the old order (build lock only, no hold, and a
/// `held` that ignores the build lock) the prune deletes the tree and this goes red.
#[test]
fn a_prune_during_a_held_build_keeps_the_tree_and_its_lock_file() {
    let scr = Scratch::new("cache-build-order");
    let root = scr.join("root");
    scratch::run_ignored_test_in_child(
        module_path!(),
        "prune_during_build_body",
        &[("WJ_CARGO_TARGET_ROOT", root.as_os_str())],
    );
}

#[test]
#[ignore = "child body of a_prune_during_a_held_build_keeps_the_tree_and_its_lock_file"]
fn prune_during_build_body() {
    if !scratch::in_test_child() {
        return;
    }
    let root = std::path::PathBuf::from(
        std::env::var_os("WJ_CARGO_TARGET_ROOT").expect("root from the parent"),
    );
    let _ = fs::remove_dir_all(&root);
    populate(&root);
    let verify = cargo_cache::target_dir(TargetKind::Verify);
    let owned = active::own_tree(&verify).expect("own the verify tree");
    let lock_path = verify.join(".wj-build.lock");
    let ident = |p: &Path| {
        let m = fs::metadata(p).expect("lock file exists");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            (m.dev(), m.ino())
        }
        #[cfg(not(unix))]
        {
            (m.len(), 0u64)
        }
    };
    let before = ident(&lock_path);
    cargo_cache::prune(aggressive(false));
    // the old tree is hours old: only the hold keeps it
    assert!(
        verify.join("debug/deps/libx.rlib").exists(),
        "a prune deleted the verify tree under a held build"
    );
    assert!(lock_path.exists(), "a prune removed the held build lock");
    assert_eq!(
        ident(&lock_path),
        before,
        "the build lock file was replaced"
    );
    drop(owned);
    let _ = fs::remove_dir_all(&root);
}

/// `wj test` must take the tree before its own `reclaim` (the order that lets a prune delete the held lock).
#[test]
fn wj_test_owns_the_verify_tree_before_it_reclaims() {
    let src = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/test_runner/mod.rs"
    ))
    .unwrap();
    let own = src
        .find("active::own_tree(")
        .expect("test runner owns the verify tree");
    let reclaim = src
        .find("cargo_cache::reclaim()")
        .expect("test runner reclaims");
    assert!(
        own < reclaim,
        "reclaim runs before the verify tree is owned"
    );
}
