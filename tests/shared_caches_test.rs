//! The shared stores every checking or interpreting command installs through `cli::session::share_caches`
//! (`src/cli/session.rs`): each command goes through it, a changed build key is a cold run (never a stale answer),
//! and two processes writing one cache root leave whole entries.
//! Run: cargo test --release --test shared_caches

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windjammer::analyzer::{install_layer_store, shared_entry, LayerStore};
use windjammer::cargo_cache::entries::RegistryStore;
use windjammer::ir::stdlib_tables::StdlibTables;

/// The layer store is process-wide: tests that install one take turns.
static INSTALL: Mutex<()> = Mutex::new(());

/// Every command that checks or interprets installs the stores through the one entry point, and nothing else installs them.
#[test]
fn every_checking_command_installs_the_stores_through_the_session() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
    // the drivers that run the front end or the interpreter (`wj check`, `run`, `replay`, `test --interpret`, `verify`, ...)
    for rel in [
        "cli/check.rs",
        "cli/run_dev.rs",
        "cli/verify.rs",
        "cli/build_caps.rs",
        "cli/build_json.rs",
        "cli/code_mode.rs",
        "cli/errors.rs",
        "bin/wj_cli_cmds.rs",
    ] {
        assert!(read(rel).contains("session::share_caches()"), "{rel} checks or interprets without `session::share_caches()`");
    }
    // the installs themselves live in the session module only
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            if p.extension().is_none_or(|x| x != "rs") || rel == "cli/session.rs" || rel.starts_with("analyzer/") || rel == "check/shared_cache.rs" || rel == "interpreter/compiled_facts.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            for call in ["install_layer_store(", "install_fact_store(", "shared_cache::install("] {
                assert!(!text.contains(call), "{rel} installs a store with `{call}`: use `cli::session::share_caches()`");
            }
        }
    }
}

/// An in-memory store that counts its entries.
#[derive(Default)]
struct Mem(Mutex<HashMap<String, String>>);

impl LayerStore for Mem {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().unwrap().get(key).cloned()
    }
    fn put(&self, key: &str, text: &str) {
        self.0.lock().unwrap().insert(key.to_string(), text.to_string());
    }
}

/// The stored stdlib tables are the computed ones; a different compiler key reads another entry, so a changed build
/// never reads a stale one; the same key hits.
#[test]
fn a_changed_build_key_is_a_cold_run() {
    let _turn = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    let store = Arc::new(Mem::default());
    struct Shared(Arc<Mem>);
    impl LayerStore for Shared {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key)
        }
        fn put(&self, key: &str, text: &str) {
            self.0.put(key, text)
        }
    }
    let entries = || store.0.lock().unwrap().len();
    let key_of = |compiler: &str| {
        install_layer_store(Arc::new(Shared(store.clone())), compiler.to_string());
        shared_entry("stdlib-tables").expect("a store is installed").1
    };
    assert_ne!(key_of("build-a"), key_of("build-b"), "the compiler build is part of the key");
    assert_eq!(key_of("build-a"), key_of("build-a"));
    assert_ne!(shared_entry("stdlib-tables").unwrap().1, shared_entry("other-table").unwrap().1);

    install_layer_store(Arc::new(Shared(store.clone())), "build-a".to_string());
    let computed = serde_json::to_string(&StdlibTables::compute()).unwrap();
    let cold = StdlibTables::load_or_compute();
    assert_eq!(entries(), 1, "a cold run stores its entry");
    let warm = StdlibTables::load_or_compute();
    assert_eq!(entries(), 1, "a warm run reads it back");
    assert_eq!(serde_json::to_string(&cold).unwrap(), computed);
    assert_eq!(serde_json::to_string(&warm).unwrap(), computed, "the stored tables are the computed ones");

    install_layer_store(Arc::new(Shared(store.clone())), "build-b".to_string());
    let other = StdlibTables::load_or_compute();
    assert_eq!(entries(), 2, "another build key misses and stores its own entry");
    assert_eq!(serde_json::to_string(&other).unwrap(), computed);
}

/// Two writers on one cache root: every entry is whole afterwards, and no temporary file is left.
#[test]
fn concurrent_writers_leave_whole_entries() {
    let _turn = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    let dir: PathBuf = std::env::temp_dir().join(format!("wj-shared-caches-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    struct Disk(RegistryStore);
    impl LayerStore for Disk {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key)
        }
        fn put(&self, key: &str, text: &str) {
            self.0.put(key, text)
        }
    }
    install_layer_store(Arc::new(Disk(RegistryStore { dir: dir.clone() })), "build-c".to_string());
    let computed = serde_json::to_string(&StdlibTables::compute()).unwrap();
    let go = Arc::new(std::sync::Barrier::new(2));
    let writers: Vec<_> = (0..2)
        .map(|_| {
            let go = go.clone();
            std::thread::spawn(move || {
                go.wait(); // both miss, both store: the same key
                serde_json::to_string(&StdlibTables::load_or_compute()).unwrap()
            })
        })
        .collect();
    for w in writers {
        assert_eq!(w.join().unwrap(), computed);
    }
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names.iter().filter(|n| n.ends_with(".json")).count(), 1, "one entry: {names:?}");
    assert!(names.iter().all(|n| !n.contains(".tmp")), "no temporary file is left: {names:?}");
    let stored = std::fs::read_to_string(dir.join(names.iter().find(|n| n.ends_with(".json")).unwrap())).unwrap();
    assert_eq!(serde_json::to_string(&serde_json::from_str::<StdlibTables>(&stored).unwrap()).unwrap(), computed, "the entry on disk is whole");
    let _ = std::fs::remove_dir_all(&dir);
}
