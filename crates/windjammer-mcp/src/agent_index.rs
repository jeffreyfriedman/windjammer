//! Embedded agent index artifacts for MCP resources and tools.

use serde_json::Value;
use std::path::PathBuf;

fn agent_index_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../agent_index")
}

/// The index provenance (`index_meta.json`), rendered now (a built file only when the render fails).
pub fn load_embedded_index() -> Result<Value, String> {
    artifact("index_meta.json")
}

/// The error catalog (`errors.json`), rendered now from the registry. The built index files are gitignored build output
/// that nothing keeps current, so a built copy is read only when the render fails
/// ([`windjammer::agent_index::load_artifact`]).
pub fn load_errors_json() -> Result<Value, String> {
    artifact("errors.json")
}

fn artifact(name: &str) -> Result<Value, String> {
    windjammer::agent_index::load_artifact(&agent_index_dir(), name)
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
    serde_json::to_string_pretty(&artifact(name)?).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windjammer::agent_index::load_artifact;

    /// The index files are gitignored build output: with none built, every artifact MCP reads, `index_meta.json`
    /// included, is rendered from the compiler, and a stale built file never shadows the render (the policy's
    /// must-fail cases are in tests/mcp_guardrails_test.rs).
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
            let v = load_artifact(empty.path(), name)
                .unwrap_or_else(|e| panic!("{name} with no built index: {e}"));
            assert!(!v.is_null(), "{name}");
        }
        std::fs::write(
            empty.path().join("index_meta.json"),
            r#"{"windjammer_version":"stale"}"#,
        )
        .unwrap();
        assert_eq!(
            load_artifact(empty.path(), "index_meta.json").unwrap()["windjammer_version"],
            env!("CARGO_PKG_VERSION"),
            "the render wins over a built file"
        );
        assert!(
            load_artifact(empty.path(), "no_such.json").is_err(),
            "an unknown artifact is an error"
        );
    }
}
