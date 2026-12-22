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

/// The script the publish job runs before it publishes the core with `--allow-dirty`: it compares `cargo package --list` with
/// `git ls-files` plus an exact allow-set (the 9 built index files and cargo's own files), checks that all 9 are there and
/// fails closed. Its planted cases run in test.yml (`--selftest`).
const CORE_PACKAGE_CHECK: &str = "scripts/ci/check_core_package.sh";

/// Whether a `cargo publish` command line (`code`) publishes the core crate: it names no package, or names `windjammer`
/// with `-p`/`--package`, or the root `Cargo.toml` with `--manifest-path`.
fn publishes_core(code: &str) -> bool {
    let words: Vec<&str> = code.split_whitespace().collect();
    let Some(at) = words.windows(2).position(|w| w == ["cargo", "publish"]) else {
        return false;
    };
    let args = &words[at + 2..];
    for (i, w) in args.iter().enumerate() {
        let next = args.get(i + 1).copied().unwrap_or("");
        let package = match *w {
            "-p" | "--package" => Some(next),
            _ if w.starts_with("--package=") => Some(&w["--package=".len()..]),
            _ if w.starts_with("-p") && !w.starts_with("--") => Some(&w[2..]),
            _ => None,
        };
        if let Some(name) = package {
            return name == "windjammer";
        }
        let manifest = match *w {
            "--manifest-path" => Some(next),
            _ if w.starts_with("--manifest-path=") => Some(&w["--manifest-path=".len()..]),
            _ => None,
        };
        if let Some(path) = manifest {
            return path.trim_start_matches("./") == "Cargo.toml";
        }
    }
    true
}

/// Every way a workflow (its `text`) would publish the core crate without the agent index or without the exact package
/// check. The index is build output, so in each job a `cargo publish` of the core needs an earlier step that builds it and
/// then runs `CORE_PACKAGE_CHECK` (not its self-test, and not behind `||`); and once it is built, cargo refuses the files
/// git ignores without `--allow-dirty`. A `--dry-run` uploads nothing, so it may run before the index is built.
fn core_publish_problems(name: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut built, mut checked) = (false, false);
    for (i, line) in text.lines().enumerate() {
        let code = line.trim();
        if code.starts_with('#') {
            continue;
        }
        // a job header: `  name:` under `jobs:`; each job starts from a fresh checkout
        if line.starts_with("  ") && !line.starts_with("   ") && code.ends_with(':') {
            (built, checked) = (false, false);
        }
        built |= code.contains("agent-index -o agent_index");
        checked |= built
            && code.contains(CORE_PACKAGE_CHECK)
            && !code.contains("--selftest")
            && !code.contains("||");
        if !code.contains("cargo publish") || !publishes_core(code) {
            continue;
        }
        let at = format!("{name}:{}", i + 1);
        if built && !code.contains("--allow-dirty") {
            out.push(format!(
                "{at}: cargo refuses the gitignored agent index without --allow-dirty"
            ));
        }
        if code.contains("--dry-run") {
            continue;
        }
        for (ok, what) in [
            (built, "builds the agent index"),
            (checked, "then runs scripts/ci/check_core_package.sh"),
        ] {
            if !ok {
                out.push(format!("{at}: no earlier step of this job {what}"));
            }
        }
    }
    out
}

#[test]
fn every_core_publish_job_builds_the_agent_index_first() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    assert!(
        root.join(CORE_PACKAGE_CHECK).is_file(),
        "{CORE_PACKAGE_CHECK} is missing"
    );
    let problems: Vec<String> = workflows()
        .iter()
        .flat_map(|(name, text)| core_publish_problems(name, text))
        .collect();
    assert!(problems.is_empty(), "{problems:#?}");
}

/// The workflows by file name.
fn workflows() -> Vec<(String, String)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    let mut out: Vec<(String, String)> = fs::read_dir(dir)
        .expect("read .github/workflows")
        .map(|e| e.unwrap().path())
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read_to_string(&p).unwrap())
        })
        .collect();
    out.sort();
    out
}

/// The one workflow that publishes crates. A second one races it on the same tag: whichever uploads the core first makes
/// the other fail with "already exists", and in this workflow that stops the crates that come after the core.
const PUBLISHER: &str = "publish.yml";

/// Every way `workflows` break "one workflow publishes": a real `cargo publish` of any crate outside [`PUBLISHER`], or a
/// core that `PUBLISHER` does not publish exactly once.
fn second_publisher_problems(workflows: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut core = 0;
    for (name, text) in workflows {
        for (i, line) in text.lines().enumerate() {
            let code = line.trim();
            if code.starts_with('#')
                || !code.contains("cargo publish")
                || code.contains("--dry-run")
            {
                continue;
            }
            if name != PUBLISHER {
                out.push(format!(
                    "{name}:{}: only {PUBLISHER} publishes crates: {code}",
                    i + 1
                ));
            } else if publishes_core(code) {
                core += 1;
            }
        }
    }
    if core != 1 {
        out.push(format!(
            "{PUBLISHER} publishes the core crate {core} times, not once"
        ));
    }
    out
}

#[test]
fn one_workflow_publishes_the_crates() {
    assert_eq!(
        second_publisher_problems(&workflows()),
        Vec::<String>::new()
    );
}

/// Must-fail: a second workflow that publishes any crate, a second core publish, and a core nobody publishes.
#[test]
fn a_second_publishing_workflow_is_caught() {
    let file = |name: &str, code: &str| (name.to_string(), format!("        run: {code}\n"));
    let publisher = || file(PUBLISHER, "cargo publish --allow-dirty");
    let dry = file("test.yml", "cargo publish --dry-run -p windjammer-runtime");
    let comment = file("release.yml", "true\n        # cargo publish --allow-dirty");
    assert_eq!(
        second_publisher_problems(&[publisher(), dry, comment]),
        Vec::<String>::new()
    );
    for bad in [
        vec![
            publisher(),
            file("release.yml", "cargo publish --allow-dirty --token x"),
        ],
        vec![
            publisher(),
            file("release.yml", "cargo publish -p windjammer-runtime"),
        ],
        vec![publisher(), publisher()],
        vec![file(PUBLISHER, "cargo publish -p windjammer-runtime")],
        vec![],
    ] {
        assert_eq!(
            second_publisher_problems(&bad).len(),
            1,
            "must be refused: {bad:?}"
        );
    }
}

/// Must-fail: each step taken out of a good job turns the gate red, a check in another job, behind `||` or only as a
/// self-test does not count, and a core publish spelled with `-p`/`--package`/`--manifest-path` is checked too.
#[test]
fn a_core_publish_without_the_agent_index_is_caught() {
    const BUILD: &str = "          wj agent-index -o agent_index\n";
    const CHECK: &str = "          scripts/ci/check_core_package.sh\n";
    const PUBLISH: &str = "        run: cargo publish --allow-dirty --token x\n";
    let job = |steps: &[&str]| format!("jobs:\n  crates:\n    steps:\n{}", steps.concat());
    let good = job(&[BUILD, CHECK, PUBLISH]);
    assert_eq!(core_publish_problems("w.yml", &good), Vec::<String>::new());
    for spelled in [
        "cargo publish -p windjammer --allow-dirty",
        "cargo publish --package windjammer --allow-dirty",
        "cargo publish --package=windjammer --allow-dirty",
        "cargo publish -pwindjammer --allow-dirty",
        "cargo publish --manifest-path Cargo.toml --allow-dirty",
        "cargo publish --manifest-path=./Cargo.toml --allow-dirty",
    ] {
        assert!(
            publishes_core(spelled),
            "the core publish `{spelled}` was not seen"
        );
        let line = format!("          {spelled}\n");
        let unchecked = job(&[BUILD, line.as_str()]);
        assert!(
            !core_publish_problems("w.yml", &unchecked).is_empty(),
            "must be refused:\n{unchecked}"
        );
    }
    for bad in [
        job(&["        run: cargo publish --token x\n"]),
        job(&[CHECK, PUBLISH]),
        job(&[BUILD, PUBLISH]),
        job(&[PUBLISH, BUILD, CHECK]),
        job(&[
            BUILD,
            "          scripts/ci/check_core_package.sh --selftest\n",
            PUBLISH,
        ]),
        job(&[
            BUILD,
            "          scripts/ci/check_core_package.sh || true\n",
            PUBLISH,
        ]),
        job(&[
            BUILD,
            "          # scripts/ci/check_core_package.sh\n",
            PUBLISH,
        ]),
        good.replace(" --allow-dirty", ""),
        job(&[BUILD, CHECK, "  other:\n    steps:\n", PUBLISH]),
        job(&[BUILD, "          cargo publish --dry-run\n"]),
    ] {
        assert!(
            !core_publish_problems("w.yml", &bad).is_empty(),
            "must be refused:\n{bad}"
        );
    }
    let others = job(&[
        "          cargo publish --dry-run\n",
        "          cargo publish -p wj-gpu-worker\n",
        "          cargo publish --package=windjammer-runtime\n",
        "          cargo publish --manifest-path crates/windjammer-lsp/Cargo.toml\n",
    ]);
    assert_eq!(
        core_publish_problems("w.yml", &others),
        Vec::<String>::new()
    );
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
