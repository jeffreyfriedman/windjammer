//! Fixture loading shared by the test files.

use std::path::{Path, PathBuf};

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

pub fn read(rel: &str) -> String {
    let path = fixtures().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Every `.kir` file under `dir` (relative to the fixtures), sorted, as (relative path, text).
pub fn all_in(dir: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let rd = std::fs::read_dir(fixtures().join(dir)).unwrap_or_else(|e| panic!("{dir}: {e}"));
    for entry in rd {
        let name = entry
            .expect("dir entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        if name.ends_with(".kir") {
            let rel = format!("{dir}/{name}");
            let text = read(&rel);
            out.push((rel, text));
        }
    }
    out.sort();
    assert!(!out.is_empty(), "no fixtures in {dir}");
    out
}
