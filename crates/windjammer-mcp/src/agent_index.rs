//! Embedded agent index artifacts for MCP resources and tools.

use serde_json::Value;
use std::path::PathBuf;

fn agent_index_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../agent_index")
}

/// The index provenance (`index_meta.json`): the built file when `wj agent-index` has written one, else rendered now.
pub fn load_embedded_index() -> Result<Value, String> {
    artifact("index_meta.json")
}

/// The built `errors.json` when `wj agent-index` has written one, else a fresh render from the registry. The index files
/// are build output (gitignored), so a checkout that has not run `wj agent-index` still answers.
pub fn load_errors_json() -> Result<Value, String> {
    artifact("errors.json")
}

fn artifact(name: &str) -> Result<Value, String> {
    artifact_in(&agent_index_dir(), name)
}

/// `name` from the built index in `dir`, else rendered now; a built file that does not parse is an error, never skipped.
fn artifact_in(dir: &std::path::Path, name: &str) -> Result<Value, String> {
    if let Ok(text) = std::fs::read_to_string(dir.join(name)) {
        return serde_json::from_str(&text)
            .map_err(|e| format!("{}: {e}", dir.join(name).display()));
    }
    windjammer::agent_index::render_artifact(name).map_err(|e| e.to_string())
}

pub fn resource_uri_list() -> Vec<(String, String)> {
    vec![
        (
            "windjammer://errors/catalog".to_string(),
            "Windjammer error code catalog".to_string(),
        ),
        (
            "windjammer://stdlib/overview".to_string(),
            "Windjammer stdlib overview".to_string(),
        ),
        (
            "windjammer://spec/tests".to_string(),
            "Language spec test index".to_string(),
        ),
    ]
}

pub fn read_resource(uri: &str) -> Result<String, String> {
    let base = agent_index_dir();
    if uri.starts_with("windjammer://errors/WJ") {
        let code = uri.trim_start_matches("windjammer://errors/");
        let catalog = load_errors_json()?;
        if let Some(entry) = catalog.get(code) {
            return serde_json::to_string_pretty(entry).map_err(|e| e.to_string());
        }
        return Err(format!("Unknown error code: {}", code));
    }
    let name = match uri {
        "windjammer://errors/catalog" => "errors.json",
        "windjammer://stdlib/overview" => "stdlib.json",
        "windjammer://spec/tests" => "spec.json",
        _ => return Err(format!("Unknown resource URI: {}", uri)),
    };
    if let Ok(text) = std::fs::read_to_string(base.join(name)) {
        return Ok(text);
    }
    serde_json::to_string_pretty(&artifact(name)?).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The index files are gitignored build output: with none built, every artifact MCP reads, `index_meta.json`
    /// included, is rendered from the compiler; a built file wins; a corrupt one is an error that names it.
    #[test]
    fn every_artifact_loads_without_a_built_index() {
        let empty = tempfile::tempdir().unwrap();
        for name in [
            "index_meta.json",
            "errors.json",
            "stdlib.json",
            "spec.json",
            "effects_taint.json",
        ] {
            let v = artifact_in(empty.path(), name)
                .unwrap_or_else(|e| panic!("{name} with no built index: {e}"));
            assert!(!v.is_null(), "{name}");
        }
        let meta = artifact_in(empty.path(), "index_meta.json").unwrap();
        assert_eq!(
            meta["windjammer_version"],
            env!("CARGO_PKG_VERSION"),
            "rendered meta names this compiler"
        );
        std::fs::write(
            empty.path().join("index_meta.json"),
            r#"{"windjammer_version":"built"}"#,
        )
        .unwrap();
        assert_eq!(
            artifact_in(empty.path(), "index_meta.json").unwrap()["windjammer_version"],
            "built",
            "a built file wins"
        );
        // red: a corrupt built file is an error naming it, not a silent fallback
        std::fs::write(empty.path().join("index_meta.json"), "{not json").unwrap();
        let err = artifact_in(empty.path(), "index_meta.json").unwrap_err();
        assert!(err.contains("index_meta.json"), "{err}");
        assert!(
            artifact_in(empty.path(), "no_such.json").is_err(),
            "an unknown artifact is an error"
        );
    }
}
