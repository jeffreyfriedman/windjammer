//! Generate agent-facing index artifacts for MCP resources and tools.

pub mod docs_search;
pub mod verified;

use anyhow::{Context, Result};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

/// Artifacts that `wj agent-index` renders from the compiler itself, with no repository input beyond `std/`.
/// None of them is committed: the release and package steps run `wj agent-index -o agent_index` (they are gitignored),
/// and tests and the MCP server render them in memory with [`render_artifact`].
pub const ARTIFACTS: [&str; 6] = ["errors.json", "effects_taint.json", "stdlib.json", "spec.json", "changelog.json", "lint_policy.json"];

/// Fresh render of one artifact in [`ARTIFACTS`].
pub fn render_artifact(name: &str) -> Result<serde_json::Value> {
    Ok(match name {
        "errors.json" => errors_json(),
        "effects_taint.json" => generate_effects_taint_surface(),
        "stdlib.json" => generate_stdlib_index()?,
        "spec.json" => generate_spec_index()?,
        "changelog.json" => json!({
            "source": "CHANGELOG.md",
            "note": "Run wj agent-index after release to refresh"
        }),
        "lint_policy.json" => json!({
            "rules": [
                {"id": "no-rust-leakage", "forbidden": [".as_str()", ".unwrap()", "explicit &"]},
            ]
        }),
        "index_meta.json" => index_meta(),
        other => anyhow::bail!("unknown agent-index artifact `{other}`"),
    })
}

/// The artifact `name` as MCP serves it: rendered now from this compiler, and only when the render fails, the built
/// copy in `dir` from an earlier `wj agent-index`. The built files are gitignored build output that nothing keeps
/// current (an old one survives branch switches and pulls), so a stale copy must never shadow a fresh render. A built
/// copy that does not parse is an error naming it. Gate: mcp_guardrails_test::a_stale_built_artifact_never_shadows_the_render.
pub fn load_artifact(dir: &Path, name: &str) -> std::result::Result<serde_json::Value, String> {
    load_artifact_with(dir, name, render_artifact)
}

/// [`load_artifact`] with the renderer passed in, so the fallback is testable.
pub fn load_artifact_with(
    dir: &Path,
    name: &str,
    render: impl Fn(&str) -> Result<serde_json::Value>,
) -> std::result::Result<serde_json::Value, String> {
    let render_err = match render(name) {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    let built = dir.join(name);
    match fs::read_to_string(&built) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            format!(
                "{}: {e} (and the render failed: {render_err})",
                built.display()
            )
        }),
        Err(_) => Err(render_err.to_string()),
    }
}

/// The index's provenance (the `index_meta.json` artifact): this compiler's version and when it was rendered.
pub fn index_meta() -> serde_json::Value {
    json!({
        "generated_by": "wj agent-index",
        "windjammer_version": env!("CARGO_PKG_VERSION"),
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "artifact_count": 7
    })
}

/// Every registry code, keyed by code (the `errors.json` artifact).
pub fn errors_json() -> serde_json::Value {
    let registry = crate::error_codes::get_registry();
    let errors: serde_json::Map<String, serde_json::Value> = registry
        .all_codes()
        .into_iter()
        .map(|code| {
            (
                code.code.clone(),
                json!({
                    "code": code.code,
                    "title": code.title,
                    "explanation": code.explanation,
                    "causes": code.causes,
                    "solutions": code.solutions,
                    "example": code.example,
                    "rust_codes": code.rust_codes,
                    "maturity": format!("{:?}", code.maturity),
                }),
            )
        })
        .collect();
    json!(errors)
}

/// Registry codes that `errors` (an `errors.json` render) does not list. The gate behind
/// `mcp_guardrails_test::test_agent_index_errors_cover_registry`; empty means the index covers the registry.
pub fn codes_missing_from(errors: &serde_json::Value) -> Vec<String> {
    crate::error_codes::get_registry().all_codes().into_iter().filter(|c| errors.get(&c.code).is_none()).map(|c| c.code.clone()).collect()
}

pub fn generate_agent_index(output: &Path) -> Result<()> {
    fs::create_dir_all(output).context("create agent_index output dir")?;

    write_json(output.join("errors.json"), &errors_json())?;

    for name in ARTIFACTS {
        write_json(output.join(name), &render_artifact(name)?)?;
    }

    // The offline docs index (`wj docs <query>`) and the verified-example manifest, both from the sources compiled
    // into this binary: the command reads nothing from a checkout and writes nothing outside `output` (a write under
    // a path build.rs watches would recompile the library on the next build; gate:
    // build_rerun_stability_test::agent_index_writes_only_under_its_output).
    let sources = docs_search::IndexSources::embedded();
    write_json(
        output.join("verified_manifest.json"),
        &verified::manifest_from_sources(&sources.examples),
    )?;
    write_json(
        output.join("docs_index.json"),
        &serde_json::to_value(docs_search::embedded_index())?,
    )?;

    write_json(output.join("index_meta.json"), &index_meta())?;

    println!("Agent index written to {}", output.display());
    Ok(())
}

fn write_json(path: PathBuf, value: &serde_json::Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

fn repo_relative_path(path: &Path) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let rel = path
        .strip_prefix(&root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    rel.strip_prefix("./").unwrap_or(&rel).to_string()
}

fn generate_stdlib_index() -> Result<serde_json::Value> {
    let std_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("std");
    let mut files = Vec::new();
    if std_root.exists() {
        for entry in fs::read_dir(&std_root)? {
            files.push(entry?.path());
        }
    }
    Ok(json!({ "modules": stdlib_modules(files), "readme": "std/README.md" }))
}

/// The `.wj` files among `files` as index entries, ordered by module name. Directory listing order
/// differs between file systems (NTFS lists by name, ext4 by hash), so the order is declared here.
fn stdlib_modules(files: Vec<PathBuf>) -> Vec<serde_json::Value> {
    let mut named: Vec<(String, PathBuf)> = files
        .into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("wj"))
        .map(|p| (p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string(), p))
        .collect();
    named.sort();
    named
        .into_iter()
        .map(|(module, path)| json!({ "module": module, "path": repo_relative_path(&path) }))
        .collect()
}

fn generate_effects_taint_surface() -> serde_json::Value {
    use crate::ir::safety_type::Effect;
    use crate::ir::taint;

    let effects = [
        Effect::FsRead,
        Effect::FsWrite,
        Effect::NetEgress,
        Effect::NetIngress,
        Effect::ProcessSpawn,
        Effect::EnvRead,
        Effect::EnvWrite,
        Effect::Ffi,
    ];

    let effect_list: Vec<serde_json::Value> = effects
        .iter()
        .map(|e| {
            json!({
                "name": format!("{}", e),
                "description": match e {
                    Effect::FsRead => "Read from the filesystem",
                    Effect::FsWrite => "Write to the filesystem",
                    Effect::NetEgress => "Send data over the network",
                    Effect::NetIngress => "Receive data from the network",
                    Effect::ProcessSpawn => "Spawn a child process",
                    Effect::EnvRead => "Read environment variables",
                    Effect::EnvWrite => "Write environment variables",
                    Effect::Ffi => "Call foreign function interface",
                    Effect::Custom(_) => "User-defined effect",
                },
            })
        })
        .collect();

    let taint_sources = taint::stdlib_taint_sources();
    let taint_list: Vec<serde_json::Value> = taint_sources
        .iter()
        .filter_map(|c| {
            if let taint::TaintConstraint::IsSource { var, source_kind } = c {
                Some(json!({
                    "var": var.0,
                    "source_kind": format!("{:?}", source_kind),
                }))
            } else {
                None
            }
        })
        .collect();

    let sanitizers = taint::stdlib_sanitizers();
    let sanitizer_list: Vec<serde_json::Value> = sanitizers
        .iter()
        .map(|(name, desc)| {
            json!({
                "name": name,
                "protects_against": desc,
            })
        })
        .collect();

    json!({
        "effects": effect_list,
        "taint_sources": taint_list,
        "sanitizers": sanitizer_list,
        "maturity_levels": [
            {"level": "Proven", "description": "Proven correct by constraint solver"},
            {"level": "HighConfidence", "description": "Rare false positives"},
            {"level": "Heuristic", "description": "Known edge cases, may need review"},
            {"level": "Hint", "description": "Best-effort, informational"},
        ],
    })
}

fn generate_spec_index() -> Result<serde_json::Value> {
    let spec_md = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/README.md");
    Ok(json!({
        "index_file": repo_relative_path(&spec_md),
        "exists": spec_md.exists(),
        "categories": ["parser", "analyzer", "codegen", "inference", "pattern_matching"]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[serde_json::Value]) -> Vec<String> {
        v.iter().map(|m| m["module"].as_str().unwrap().to_string()).collect()
    }

    /// The index must not depend on the order the file system lists `std/`.
    #[test]
    fn stdlib_modules_do_not_depend_on_listing_order() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("std");
        let files: Vec<PathBuf> = ["subprocess", "cap", "random", "README", "log", "mime"]
            .iter()
            .map(|n| root.join(if *n == "README" { "README.md".to_string() } else { format!("{n}.wj") }))
            .collect();
        let forward = stdlib_modules(files.clone());
        let mut reversed = files.clone();
        reversed.reverse();
        let mut rotated = files;
        rotated.rotate_left(2);
        assert_eq!(names(&forward), ["cap", "log", "mime", "random", "subprocess"]);
        assert_eq!(forward, stdlib_modules(reversed));
        assert_eq!(forward, stdlib_modules(rotated));
    }

    /// A fresh render of `stdlib.json` lists every `std/*.wj` in module order, on every OS (the file is not committed).
    #[test]
    fn fresh_stdlib_index_is_in_module_order() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let fresh = render_artifact("stdlib.json").unwrap();
        let listed: Vec<PathBuf> = fs::read_dir(root.join("std")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(fresh["modules"], json!(stdlib_modules(listed)));
        assert_eq!(fresh, render_artifact("stdlib.json").unwrap(), "stdlib.json must render identically twice");
    }

    #[test]
    fn every_artifact_renders() {
        for name in ARTIFACTS {
            assert!(render_artifact(name).unwrap().is_object(), "{name}");
        }
        assert!(render_artifact("nope.json").is_err());
    }
}
