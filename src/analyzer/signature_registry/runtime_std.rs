//! Scanned WJ runtime std module names: registration and the ordered listing of this layer and its fallback chain.

use super::SignatureRegistry;

/// The runtime files whose Windjammer module name differs from the file stem: `std::csv` is `csv_mod.rs`, `std::async` is
/// `async_runtime.rs`. Declared here, one row per file; the test below fails when a runtime file ending `_mod` or `_runtime`
/// has no row (or a row has no file), so the table is the only lookup and no stem is decided by its spelling.
const RUNTIME_STEM_WJ_NAMES: &[(&str, &str)] =
    &[("async_runtime", "async"), ("csv_mod", "csv"), ("log_mod", "log"), ("regex_mod", "regex")];

/// The Windjammer module name a runtime file stem is imported as, when it differs from the stem.
pub(super) fn declared_wj_name(stem: &str) -> Option<&'static str> {
    RUNTIME_STEM_WJ_NAMES.iter().find(|(s, _)| *s == stem).map(|(_, wj)| *wj)
}

impl SignatureRegistry {
    /// Record a scanned WJ `std::module` name (`csv_mod` also registers `csv`).
    /// Identity only — does not map import paths to `windjammer_runtime::{stem}`.
    pub fn register_runtime_std_module(&mut self, rust_stem: &str) {
        if rust_stem.is_empty() {
            return;
        }
        self.runtime_std_modules.insert(rust_stem.to_string());
        if let Some(short) = declared_wj_name(rust_stem) {
            self.runtime_std_modules.insert(short.to_string());
        }
    }

    /// Every scanned WJ runtime std module name and every WJ name with a runtime file stem, across all layers, sorted and
    /// without duplicates. Test-only: the std module table test checks the table against it.
    #[cfg(test)]
    pub fn runtime_std_module_names(&self) -> Vec<String> {
        let names: std::collections::BTreeSet<&String> =
            self.layers().flat_map(|l| l.runtime_std_modules.iter().chain(l.runtime_std_rust_stems.keys())).collect();
        names.into_iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::RUNTIME_STEM_WJ_NAMES;

    #[test]
    fn the_stem_table_is_every_renamed_runtime_file() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/windjammer-runtime/src");
        let mut renamed: Vec<String> = std::fs::read_dir(&dir)
            .expect("runtime src dir")
            .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".rs").map(str::to_string))
            .filter(|stem| stem.ends_with("_mod") || stem.ends_with("_runtime"))
            .collect();
        renamed.sort();
        let declared: Vec<String> = RUNTIME_STEM_WJ_NAMES.iter().map(|(s, _)| s.to_string()).collect();
        assert_eq!(renamed, declared, "RUNTIME_STEM_WJ_NAMES must list every runtime file ending _mod or _runtime, sorted");
    }
}
