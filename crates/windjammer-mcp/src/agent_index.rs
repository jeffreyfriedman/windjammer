//! Embedded agent index artifacts for MCP resources and tools.

use serde_json::Value;
use std::path::PathBuf;

fn agent_index_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../agent_index")
}

pub fn load_embedded_index() -> Result<Value, String> {
    let path = agent_index_dir().join("index_meta.json");
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// The built `errors.json` when `wj agent-index` has written one, else a fresh render from the registry. The index files
/// are build output (gitignored), so a checkout that has not run `wj agent-index` still answers.
pub fn load_errors_json() -> Result<Value, String> {
    artifact("errors.json")
}

fn artifact(name: &str) -> Result<Value, String> {
    if let Ok(text) = std::fs::read_to_string(agent_index_dir().join(name)) {
        return serde_json::from_str(&text).map_err(|e| e.to_string());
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
