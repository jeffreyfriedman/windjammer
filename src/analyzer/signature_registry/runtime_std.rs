//! Scanned WJ runtime std module names: registration and the ordered listing of this layer and its fallback chain.

use super::SignatureRegistry;

impl SignatureRegistry {
    /// Record a scanned WJ `std::module` name (`csv_mod` also registers `csv`).
    /// Identity only — does not map import paths to `windjammer_runtime::{stem}`.
    pub fn register_runtime_std_module(&mut self, rust_stem: &str) {
        if rust_stem.is_empty() {
            return;
        }
        self.runtime_std_modules.insert(rust_stem.to_string());
        if let Some(short) = rust_stem.strip_suffix("_mod") {
            self.runtime_std_modules.insert(short.to_string());
        }
        if let Some(short) = rust_stem.strip_suffix("_runtime") {
            self.runtime_std_modules.insert(short.to_string());
        }
    }

    /// Every scanned WJ runtime std module name and every WJ name with a runtime file stem, across all layers, sorted and
    /// without duplicates.
    pub fn runtime_std_module_names(&self) -> Vec<String> {
        let names: std::collections::BTreeSet<&String> =
            self.layers().flat_map(|l| l.runtime_std_modules.iter().chain(l.runtime_std_rust_stems.keys())).collect();
        names.into_iter().cloned().collect()
    }
}
