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

/// `value` with the keys of every object in sorted order, whatever order the maps were serialized in.
fn canonical(value: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map.into_iter().map(|(k, v)| (k, canonical(v))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

/// A hash of what `meta` says, the same for the same facts however a read left the order of its maps.
pub fn facts_of(meta: &ModuleMetadata) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut said = meta.clone();
    said.analysis_fingerprint = None;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let canonical = serde_json::to_value(&said).map(canonical).unwrap_or_default();
    canonical.to_string().hash(&mut h);
    h.finish()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::analyzer::FunctionSignature;
    use std::collections::HashMap;

    /// A sidecar as a build reads it from disk: through its file text, so its maps are freshly built.
    pub(crate) fn read_back(meta: &ModuleMetadata) -> ModuleMetadata {
        serde_json::from_str(&serde_json::to_string(meta).unwrap()).unwrap()
    }

    pub(crate) fn peer_with_functions(n: usize) -> ModuleMetadata {
        let functions: HashMap<String, FunctionSignature> =
            (0..n).map(|i| (format!("f{i}"), FunctionSignature { name: format!("f{i}"), ..Default::default() })).collect();
        let structs = (0..n).map(|i| (format!("S{i}"), (0..n).map(|j| (format!("x{j}"), "int".to_string())).collect())).collect();
        ModuleMetadata {
            module_path: "peer".to_string(),
            functions,
            structs,
            trait_impls: HashMap::new(),
            copy_structs: Vec::new(),
            non_copy_structs: Vec::new(),
            version: String::new(),
            analysis_fingerprint: None,
        }
    }

    #[test]
    fn the_facts_of_a_sidecar_do_not_depend_on_the_order_of_its_maps_after_a_read() {
        let meta = peer_with_functions(12);
        let first = facts_of(&meta);
        for _ in 0..20 {
            assert_eq!(facts_of(&read_back(&meta)), first);
        }
    }

    #[test]
    fn the_canonical_form_sorts_the_keys_of_every_object() {
        let value: serde_json::Value = serde_json::from_str(r#"{"b":{"y":1,"x":2},"a":[{"d":1,"c":2}]}"#).unwrap();
        assert_eq!(canonical(value).to_string(), r#"{"a":[{"c":2,"d":1}],"b":{"x":2,"y":1}}"#);
    }
}
