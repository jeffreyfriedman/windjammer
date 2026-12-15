//! Generate agent-facing index artifacts for MCP resources and tools.

pub mod docs_search;
pub mod verified;

use anyhow::{Context, Result};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

pub fn generate_agent_index(output: &Path) -> Result<()> {
    fs::create_dir_all(output).context("create agent_index output dir")?;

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
    write_json(output.join("errors.json"), &json!(errors))?;

    let effects_taint = generate_effects_taint_surface();
    write_json(output.join("effects_taint.json"), &effects_taint)?;

    let stdlib = generate_stdlib_index()?;
    write_json(output.join("stdlib.json"), &stdlib)?;

    let spec = generate_spec_index()?;
    write_json(output.join("spec.json"), &spec)?;

    let changelog = json!({
        "source": "CHANGELOG.md",
        "note": "Run wj agent-index after release to refresh"
    });
    write_json(output.join("changelog.json"), &changelog)?;

    let lint_policy = json!({
        "rules": [
            {"id": "no-rust-leakage", "forbidden": [".as_str()", ".unwrap()", "explicit &"]},
        ]
    });
    write_json(output.join("lint_policy.json"), &lint_policy)?;

    // Offline docs index (`wj docs <query>`) and the verified-example manifest. Both are derived
    // from files in the repository, so they are only (re)generated when run from a checkout.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if root.join("examples/verified").exists() {
        write_json(
            root.join("examples/verified/manifest.json"),
            &verified::build_manifest(&root.join("examples/verified"))?,
        )?;
    }
    let docs = docs_search::build_index(&root)?;
    write_json(output.join("docs_index.json"), &serde_json::to_value(&docs)?)?;

    let meta = json!({
        "generated_by": "wj agent-index",
        "windjammer_version": env!("CARGO_PKG_VERSION"),
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "artifact_count": 7
    });
    write_json(output.join("index_meta.json"), &meta)?;

    crate::nprintln!("Agent index written to {}", output.display());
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

    /// The committed `agent_index/stdlib.json` lists every `std/*.wj` in module order, on every OS.
    #[test]
    fn committed_stdlib_index_is_in_module_order() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let text = fs::read_to_string(root.join("agent_index/stdlib.json")).unwrap();
        let committed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let listed: Vec<PathBuf> = fs::read_dir(root.join("std")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(committed["modules"], json!(stdlib_modules(listed)), "run `wj agent-index` to refresh agent_index/stdlib.json");
    }
}
