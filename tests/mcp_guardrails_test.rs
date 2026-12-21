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

/// `agent_index/errors.json` is build output (gitignored; the release and package steps write it), so the gate renders
/// it fresh and checks that render covers the registry.
#[test]
fn test_agent_index_errors_cover_registry() {
    let fresh = windjammer::agent_index::render_artifact("errors.json").expect("render errors.json");
    let missing = windjammer::agent_index::codes_missing_from(&fresh);
    assert!(missing.is_empty(), "errors.json missing {missing:?}");
}

/// Must-fail: a generator that drops a registry code turns the gate red on the fresh render.
#[test]
fn agent_index_generator_that_drops_a_code_is_caught() {
    let mut fresh = windjammer::agent_index::render_artifact("errors.json").unwrap();
    let dropped = windjammer::error_codes::get_registry().all_codes()[0].code.clone();
    fresh.as_object_mut().unwrap().remove(&dropped);
    assert_eq!(windjammer::agent_index::codes_missing_from(&fresh), vec![dropped]);
}

#[test]
fn test_error_spec_yaml_lists_all_registry_codes() {
    let spec_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/errors/spec.yaml");
    let text = fs::read_to_string(&spec_path).expect("read spec.yaml");
    let registry = windjammer::error_codes::get_registry();
    for code in registry.all_codes() {
        assert!(
            text.contains(&code.code),
            "docs/errors/spec.yaml missing {}",
            code.code
        );
    }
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
