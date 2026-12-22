//! One setup for every command that checks or interprets: the shared stores that make a repeat run cheap.
//!
//! The three stores are keyed by content and by the compiler build (`check::shared_cache::compiler_key`; the
//! stdlib tables also by the fingerprint of the std sources baked into the build, `analyzer::shared_entry`), so
//! a build or std change is a cold run, never a stale answer. Writes are a temporary file renamed into place
//! (`cargo_cache::entries::write_bytes`), so two processes sharing a cache root leave whole entries. Commands call
//! [`share_caches`] before they check or interpret anything; `tests/shared_caches_test.rs` holds them to it.

use crate::check;

/// Install the registry layer, the per-file analysis cache and the interpreter's run facts, once per process.
/// A build of unknown origin has no compiler key and installs the stores that need none.
pub fn share_caches() {
    share_registry_layer();
    share_analysis();
    share_run_facts();
}

/// The per-file analysis cache shared by every checkout of this user (`<cache root>/analysis`, content-keyed:
/// `check/shared_cache.rs`).
fn share_analysis() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let store = AnalysisDir(crate::cargo_cache::entries::AnalysisStore { dir: crate::cargo_cache::entries::analysis_dir() });
        check::shared_cache::install(std::sync::Arc::new(store));
    });
}

/// The scanned runtime signature layer, shared by every process of this compiler build (`<cache root>/registry`,
/// `analyzer/signature_registry/snapshot.rs`). Needs no project, so every check installs it.
fn share_registry_layer() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let layer = crate::cargo_cache::entries::RegistryStore { dir: crate::cargo_cache::entries::registry_dir() };
        if let Some(compiler) = check::shared_cache::compiler_key() {
            crate::analyzer::install_layer_store(std::sync::Arc::new(RegistryDir(layer)), compiler);
        }
    });
}

/// Facts the interpreter computes about one file with the compiler's analysis (literal widths), kept next to the
/// cached checks (`<cache root>/runs`, `check/run_cache.rs`).
fn share_run_facts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| crate::interpreter::compiled_facts::install_fact_store(std::sync::Arc::new(RunFacts)));
}

struct RunFacts;

impl crate::interpreter::compiled_facts::FactStore for RunFacts {
    fn get(&self, key: &str, _program: &crate::parser::Program<'static>) -> Option<String> {
        let text = crate::cargo_cache::entries::read(&crate::cargo_cache::entries::runs_dir(), &check::run_cache::fact_key(key)?)?;
        check::run_cache::decode(&text)
    }
    fn put(&self, key: &str, program: &crate::parser::Program<'static>, text: &str) {
        let (Some(key), Some(entry)) = (check::run_cache::fact_key(key), check::run_cache::encode_fact(program, text)) else { return };
        let runs = crate::cargo_cache::entries::runs_dir();
        let _ = std::fs::create_dir_all(&runs);
        crate::cargo_cache::entries::write(&runs, &key, &entry, crate::cargo_cache::entries::RUNS_MAX_ENTRIES);
    }
}

struct RegistryDir(crate::cargo_cache::entries::RegistryStore);

impl crate::analyzer::LayerStore for RegistryDir {
    fn get(&self, key: &str) -> Option<String> {
        self.0.get(key)
    }
    fn put(&self, key: &str, text: &str) {
        self.0.put(key, text)
    }
    fn get_bytes(&self, key: &str) -> Option<Vec<u8>> {
        self.0.get_bytes(key)
    }
    fn put_bytes(&self, key: &str, bytes: &[u8]) {
        self.0.put_bytes(key, bytes)
    }
}

struct AnalysisDir(crate::cargo_cache::entries::AnalysisStore);

impl check::shared_cache::SharedStore for AnalysisDir {
    fn get(&self, key: &str) -> Option<String> {
        self.0.get(key)
    }
    fn put(&self, key: &str, text: &str) {
        self.0.put(key, text)
    }
}

