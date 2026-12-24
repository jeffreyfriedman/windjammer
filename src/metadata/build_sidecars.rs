//! What a build may read of its own sidecars.
//!
//! Invariant: a build's output depends on its sources, never on what an earlier build left in the cache. The sidecar
//! of a file this build compiles is an output of this build: until this build has written it, the copy in the cache is
//! an earlier build's, and is not read. A cold and a warm build then read the same facts in the same order, so they
//! emit the same code.

use super::{crate_metadata, ModuleMetadata};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// The peer facts one file's build read: each sidecar and a hash of what it says (its fingerprint left out, which
/// names the generated text and not a fact a peer reads). A file generated before one of its peers is told apart by
/// them from one that already saw every peer (`compiler::settling`).
pub type PeerFacts = BTreeMap<PathBuf, u64>;

/// The sidecars of the files a build compiles that it has not written yet.
#[derive(Debug, Default, Clone)]
pub struct Unwritten(HashSet<PathBuf>);

fn canon(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

impl Unwritten {
    /// `sources` are about to be compiled.
    pub fn of<'a>(sources: impl IntoIterator<Item = &'a Path>, cache_root: &Path) -> Unwritten {
        Unwritten(sources.into_iter().map(|s| canon(&crate_metadata::meta_cache_path(s, cache_root))).collect())
    }

    /// The build wrote the sidecar of `source`.
    pub fn written(&mut self, source: &Path, cache_root: &Path) {
        let path = crate_metadata::meta_cache_path(source, cache_root);
        // as it was marked: a sidecar that did not exist then was marked as spelled
        self.0.remove(&canon(&path));
        self.0.remove(&path);
    }

    pub(super) fn contains(&self, sidecar: &Path) -> bool {
        !self.0.is_empty() && self.0.contains(&canon(sidecar))
    }
}

/// A hash of what `meta` says.
pub(super) fn facts_of(meta: &ModuleMetadata) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut said = meta.clone();
    said.analysis_fingerprint = None;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(&said).unwrap_or_default().hash(&mut h);
    h.finish()
}
