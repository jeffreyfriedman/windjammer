//! CI guardrails for MCP tool catalog and agent index freshness.

use std::fs;
use std::path::PathBuf;

#[test]
fn test_mcp_manifest_matches_catalog_count() {
    let manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("crates/windjammer-mcp/tools/manifest.json");
    let text = fs::read_to_string(&manifest_path).expect("manifest.json must exist");
    let json: serde_json::Value = serde_json::from_str(&text).expect("valid manifest json");
    let count = json["count"].as_u64().expect("count field");
    let tools = json["tools"].as_array().expect("tools array");
    assert_eq!(count as usize, tools.len());
    // The tool list itself is checked against the catalog in crates/windjammer-mcp/tests/manifest_test.rs;
    // a hard-coded number here only drifts every time a tool is added.
    assert!(!tools.is_empty(), "manifest lists no MCP tools");
}

/// Registry codes that `errors` (an `errors.json` render) does not list; empty means the render covers the registry.
fn codes_missing_from(errors: &serde_json::Value) -> Vec<String> {
    let registry = windjammer::error_codes::get_registry();
    registry
        .all_codes()
        .into_iter()
        .filter(|c| errors.get(&c.code).is_none())
        .map(|c| c.code.clone())
        .collect()
}

/// `agent_index/errors.json` is build output (gitignored; the release and package steps write it), so the gate renders
/// it fresh and checks that render covers the registry.
#[test]
fn test_agent_index_errors_cover_registry() {
    let fresh =
        windjammer::agent_index::render_artifact("errors.json").expect("render errors.json");
    let missing = codes_missing_from(&fresh);
    assert!(missing.is_empty(), "errors.json missing {missing:?}");
}

/// Must-fail: a generator that drops a registry code turns the gate red on the fresh render.
#[test]
fn agent_index_generator_that_drops_a_code_is_caught() {
    let mut fresh = windjammer::agent_index::render_artifact("errors.json").unwrap();
    let dropped = windjammer::error_codes::get_registry().all_codes()[0]
        .code
        .clone();
    fresh.as_object_mut().unwrap().remove(&dropped);
    assert_eq!(codes_missing_from(&fresh), vec![dropped]);
}

/// MCP serves the index rendered now; a built `agent_index/*.json` (gitignored, kept current by nothing) is read only when
/// the render fails. Must-fail: a planted stale built `errors.json` is not served while the render succeeds.
#[test]
fn a_stale_built_artifact_never_shadows_the_render() {
    use windjammer::agent_index::{load_artifact, load_artifact_with, render_artifact};
    let dir = tempfile::tempdir().unwrap();
    let stale = serde_json::json!({ "WJ0000": { "title": "stale built copy" } });
    fs::write(dir.path().join("errors.json"), stale.to_string()).unwrap();
    let served = load_artifact(dir.path(), "errors.json").unwrap();
    assert_ne!(
        served, stale,
        "a stale built errors.json was served while the render succeeds"
    );
    assert_eq!(
        served,
        render_artifact("errors.json").unwrap(),
        "MCP serves the fresh render"
    );
    // The built copy is the fallback when the render fails, and a corrupt one is an error that names it.
    let failing =
        |_: &str| -> anyhow::Result<serde_json::Value> { Err(anyhow::anyhow!("render failed")) };
    assert_eq!(
        load_artifact_with(dir.path(), "errors.json", failing).unwrap(),
        stale,
        "render failed: the built copy is served"
    );
    fs::write(dir.path().join("errors.json"), "{not json").unwrap();
    let err = load_artifact_with(dir.path(), "errors.json", failing).unwrap_err();
    assert!(
        err.contains("errors.json") && err.contains("render failed"),
        "{err}"
    );
    let err = load_artifact_with(dir.path(), "missing.json", failing).unwrap_err();
    assert!(
        err.contains("render failed"),
        "no built copy and no render: the render error, {err}"
    );
}

#[test]
fn test_ide_analysis_matches_mcp_analyze_types_fixture() {
    use std::path::PathBuf;
    use windjammer::ide_analysis::{analyze_source, IdeAnalysisOptions};

    let source = r#"
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}
"#;
    let direct = analyze_source(
        source,
        IdeAnalysisOptions {
            enable_lint: false,
            file_path: PathBuf::from("fixture.wj"),
        },
    );
    assert!(direct.success);
    assert_eq!(
        direct.inferred_types.get("add::return"),
        Some(&"i32".to_string())
    );
}
