//! The shared stores every checking or interpreting command installs through `test_runner::session::share_caches`
//! (`src/test_runner/session.rs`): each command goes through it, a changed build key is a cold run (never a stale answer),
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

/// The source with comments and the insides of string and character literals blanked, so a mention in a comment or a
/// brace in a string neither counts as a call nor unbalances a body.
fn code_only(src: &str) -> String {
    let b: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if c == '"' {
            out.push('"');
            i += 1;
            while i < b.len() && b[i] != '"' {
                i += if b[i] == '\\' { 2 } else { 1 };
            }
            out.push('"');
            i += 1;
        } else if c == '\'' && b.get(i + 2) == Some(&'\'') {
            out.push_str("' '");
            i += 3;
        } else if c == '\'' && b.get(i + 1) == Some(&'\\') && b.get(i + 3) == Some(&'\'') {
            out.push_str("' '");
            i += 4;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// Every `fn` in `code` (comments and literals already blanked) with its body, nested items included in the outer body.
fn functions(code: &str) -> Vec<(String, String)> {
    let mut found = vec![];
    let mut from = 0;
    while let Some(at) = code[from..].find("fn ") {
        let start = from + at;
        from = start + 3;
        if code[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let name: String = code[from..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let Some(open) = code[from..]
            .find(|c| c == '{' || c == ';')
            .map(|o| from + o)
        else {
            break;
        };
        if code.as_bytes()[open] == b';' {
            continue; // a declaration with no body
        }
        let mut depth = 0;
        let mut end = open;
        for (o, c) in code[open..].char_indices() {
            depth += (c == '{') as i32 - (c == '}') as i32;
            if depth == 0 {
                end = open + o;
                break;
            }
        }
        found.push((name, code[open..=end].to_string()));
    }
    found
}

fn rust_files(dir: &Path, into: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            if !matches!(
                p.file_name().and_then(|n| n.to_str()),
                Some("target" | "tests")
            ) {
                rust_files(&p, into);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            into.push(p);
        }
    }
}

/// Every function that starts a check or an interpreted run calls `test_runner::session::share_caches()` itself, so no command
/// (`wj check`, `replay`, `repl`, `run --pair-list`, `test --interpret`, `test --json`, MCP `check_code`, ...) runs cold or
/// with a store half installed. The list is derived: a new function that calls one of these entry points is held to it.
#[test]
fn every_checking_command_installs_the_stores_through_the_session() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![];
    rust_files(&manifest.join("src"), &mut files);
    rust_files(&manifest.join("crates"), &mut files);
    // what starts a check or an interpreted run; `src/check` and `src/interpreter` are the implementations behind them
    let entry_calls = ["check::check_path(", "::run_pair_list(", "::run_repl_with("];
    // named entry points whose body reaches the interpreter through a path the calls above do not name
    let named: [(&str, &str); 1] = [("src/bin/wj_cli_cmds.rs", "run_interpreted_tests")];
    // the legacy driver may not import `test_runner` (docs/MODULE_MAP.toml): its REPL runs without the shared stores
    let exempt = ["src/cli_execution.rs"];
    let mut seen_named = 0;
    let mut checked = 0;
    for p in files {
        let rel = p
            .strip_prefix(manifest)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel.starts_with("src/check/")
            || rel.starts_with("src/interpreter/")
            || rel == "src/test_runner/session.rs"
            || exempt.contains(&rel.as_str())
        {
            continue;
        }
        let code = code_only(&std::fs::read_to_string(&p).unwrap());
        for (name, body) in functions(&code) {
            let named_here = named.iter().any(|(f, n)| *f == rel && *n == name);
            seen_named += named_here as usize;
            if named_here || entry_calls.iter().any(|c| body.contains(c)) {
                checked += 1;
                assert!(body.contains("test_runner::session::share_caches()"), "{rel}: `fn {name}` checks or interprets without calling `test_runner::session::share_caches()`");
            }
        }
    }
    assert_eq!(
        seen_named,
        named.len(),
        "a named entry point moved or was renamed: update the list"
    );
    assert!(
        checked >= 10,
        "the scan found only {checked} entry functions: the derivation broke"
    );
}

/// The stores are installed in `session.rs` and in the three modules that define the installers; nowhere else.
#[test]
fn nothing_but_the_session_installs_a_store() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![];
    rust_files(&manifest.join("src"), &mut files);
    rust_files(&manifest.join("crates"), &mut files);
    let definitions = [
        "src/test_runner/session.rs",
        "src/analyzer/signature_registry/snapshot.rs",
        "src/interpreter/compiled_facts.rs",
        "src/check/shared_cache.rs",
    ];
    for p in files {
        let rel = p
            .strip_prefix(manifest)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if definitions.contains(&rel.as_str()) {
            continue;
        }
        let code = code_only(&std::fs::read_to_string(&p).unwrap());
        for call in [
            "install_layer_store(",
            "install_fact_store(",
            "shared_cache::install(",
        ] {
            assert!(
                !code.contains(call),
                "{rel} installs a store with `{call}`: use `test_runner::session::share_caches()`"
            );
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
