//! CI guardrails for MCP tool catalog and agent index freshness.

use std::fs;
use std::path::PathBuf;

#[test]
fn test_mcp_manifest_matches_catalog_count() {
    let manifest_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("crates/windjammer-mcp/tools/manifest.json");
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

/// The one script that publishes the crates, all of them: `publish` uploads, `dry-run` does not. It leaves out the versions
/// that are on crates.io, so a run that stopped halfway can be run again (its planted cases: `--selftest`).
const PUBLISH_SCRIPT: &str = "scripts/ci/publish_crates.sh";
/// Puts the runtime sources that `wj` embeds into the core package, and compares them with the tracked ones.
const STAGE_SCRIPT: &str = "scripts/ci/stage_runtime_source.sh";

/// The one workflow that publishes crates. A second one races it on the same tag.
const PUBLISHER: &str = "publish.yml";

/// Whether the command line `code` runs `cargo publish` itself, however it is spelled (`cargo +stable publish`,
/// `cargo --config x publish`, `$CARGO publish`), other than as a dry run.
fn cargo_publishes(code: &str) -> bool {
    let words: Vec<&str> = code
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-'))
        .collect();
    let cargo = words
        .iter()
        .position(|w| w.to_lowercase().ends_with("cargo"));
    cargo.is_some_and(|i| words[i..].contains(&"publish"))
        && !words.contains(&"--dry-run")
        && !words.contains(&"-n")
}

/// The first argument of the publish script, when `code` runs it.
fn script_command(code: &str) -> Option<&str> {
    let mut words = code.split_whitespace();
    words.find(|w| w.trim_start_matches("./") == PUBLISH_SCRIPT)?;
    Some(words.next().unwrap_or(""))
}

/// Every way `workflows` (name, text) break the publishing rules:
/// - one step of [`PUBLISHER`] runs `PUBLISH_SCRIPT publish`, and nothing else publishes: no `cargo publish` in a workflow;
/// - the agent index is build output, and the script passes `--allow-dirty` for it, so earlier steps of that job build the
///   index and then run `CORE_PACKAGE_CHECK` (not its self-test, and not behind `||`).
fn publish_problems(workflows: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut publishing = 0;
    for (name, text) in workflows {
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
            let at = format!("{name}:{}", i + 1);
            if cargo_publishes(code) {
                out.push(format!(
                    "{at}: only {PUBLISH_SCRIPT} publishes crates: {code}"
                ));
            }
            if script_command(code) != Some("publish") {
                continue;
            }
            publishing += 1;
            if name != PUBLISHER {
                out.push(format!("{at}: only {PUBLISHER} publishes crates: {code}"));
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
    }
    if publishing != 1 {
        out.push(format!(
            "the crates are published {publishing} times, not once"
        ));
    }
    out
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

#[test]
fn one_step_publishes_the_crates_after_the_package_check() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for script in [CORE_PACKAGE_CHECK, PUBLISH_SCRIPT, STAGE_SCRIPT] {
        assert!(root.join(script).is_file(), "{script} is missing");
    }
    assert_eq!(publish_problems(&workflows()), Vec::<String>::new());
}

/// Must-fail: a second publisher, a `cargo publish` beside the script in any spelling, no publisher, and each step taken out
/// of a good job. A check in another job, behind `||`, commented out or only as a self-test does not count.
#[test]
fn a_workflow_that_breaks_the_publishing_rules_is_caught() {
    const BUILD: &str = "          wj agent-index -o agent_index\n";
    const CHECK: &str = "          scripts/ci/check_core_package.sh\n";
    const PUBLISH: &str = "        run: scripts/ci/publish_crates.sh publish\n";
    let job = |steps: &[&str]| format!("jobs:\n  crates:\n    steps:\n{}", steps.concat());
    let file = |name: &str, text: String| (name.to_string(), text);
    let good = || file(PUBLISHER, job(&[BUILD, CHECK, PUBLISH]));
    let beside = |code: &str| vec![good(), file("other.yml", job(&[code]))];

    for harmless in [
        "        run: scripts/ci/publish_crates.sh dry-run --all\n",
        "        run: scripts/ci/publish_crates.sh --selftest\n",
        "        run: cargo publish --dry-run -p windjammer-runtime\n",
        "        # run: cargo publish --allow-dirty\n",
    ] {
        assert_eq!(publish_problems(&beside(harmless)), Vec::<String>::new());
    }
    for publisher in [
        "cargo publish --allow-dirty --token x",
        "cargo publish -p windjammer-runtime",
        "cargo  +stable   publish",
        "cargo --locked publish --workspace",
        "cargo --config net.retry=9 publish",
        "\"$CARGO\" publish",
        "if ! ~/.cargo/bin/cargo publish; then exit 1; fi",
        "(cargo publish)",
    ] {
        let line = format!("        run: {publisher}\n");
        assert_eq!(
            publish_problems(&beside(&line)).len(),
            1,
            "must be refused: {publisher}"
        );
    }
    let good_job = good().1;
    for bad in [
        vec![],
        vec![file(PUBLISHER, job(&[BUILD, CHECK]))],
        vec![file("release.yml", good_job.clone())],
        vec![good(), file("release.yml", good_job.clone())],
        vec![file(PUBLISHER, job(&[BUILD, CHECK, PUBLISH, PUBLISH]))],
        vec![file(PUBLISHER, job(&[PUBLISH]))],
        vec![file(PUBLISHER, job(&[CHECK, PUBLISH]))],
        vec![file(PUBLISHER, job(&[BUILD, PUBLISH]))],
        vec![file(PUBLISHER, job(&[PUBLISH, BUILD, CHECK]))],
        vec![file(
            PUBLISHER,
            good_job.replace("package.sh", "package.sh --selftest"),
        )],
        vec![file(
            PUBLISHER,
            good_job.replace("package.sh", "package.sh || true"),
        )],
        vec![file(
            PUBLISHER,
            good_job.replace("scripts/ci/check", "# scripts/ci/check"),
        )],
        vec![file(
            PUBLISHER,
            job(&[BUILD, CHECK, "  other:\n    steps:\n", PUBLISH]),
        )],
    ] {
        assert!(
            !publish_problems(&bad).is_empty(),
            "must be refused:\n{bad:#?}"
        );
    }
}

/// Must-fail harness for a script with a `--selftest`: it passes as it is, and fails with `find` replaced by `fault`, naming
/// the case `caught_by`.
#[cfg(unix)]
fn selftest_catches(script: &str, find: &str, fault: &str, caught_by: &str) {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(script);
    let dir = tempfile::tempdir().unwrap();
    let selftest = |script: &std::path::Path| {
        let out = std::process::Command::new("bash")
            .arg(script)
            .arg("--selftest")
            .env("TMPDIR", dir.path())
            .output()
            .expect("run bash");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let (passed, text) = selftest(&script);
    assert!(passed, "{text}");

    let source = fs::read_to_string(&script).unwrap();
    let blind = source.replacen(find, fault, 1);
    assert_ne!(
        blind, source,
        "`{find}` moved: plant the fault where it is now"
    );
    let planted = dir.path().join("planted.sh");
    fs::write(&planted, blind).unwrap();
    let (passed, text) = selftest(&planted);
    assert!(!passed && text.contains(caught_by), "{text}");
}

/// The script's own cases, among them a publish that stops after two crates and is run again. Must-fail: with the lookup of
/// what crates.io has taken out, the second run stops at the first crate that is there, and the self-test says so.
#[cfg(unix)]
#[test]
fn a_publish_that_stopped_halfway_can_be_run_again() {
    selftest_catches(
        PUBLISH_SCRIPT,
        "if on_crates_io \"$name\" \"$version\"; then",
        "if false; then",
        "FAIL   the second run uploads them, and nothing twice",
    );
}

/// The runtime sources in the core package are the tracked ones. Must-fail: without the byte comparison a changed copy goes
/// through; without the look at `cargo package --list` a file that `include` leaves out does.
#[cfg(unix)]
#[test]
fn the_staged_runtime_sources_are_compared_with_the_tracked_ones() {
    selftest_catches(
        STAGE_SCRIPT,
        "cmp -s \"$file\" \"$copy\"",
        "test -f \"$copy\"",
        "FAIL a staged file changed",
    );
    selftest_catches(
        STAGE_SCRIPT,
        "grep -qxF -- \"$copy\" <<<\"$packaged\"",
        "true",
        "FAIL a file the package leaves out",
    );
}

/// The script stages what build.rs embeds: the runtime crate's entry in build_support/watched.rs.
#[test]
fn the_staged_parts_are_the_embedded_ones() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let watched = fs::read_to_string(root.join("build_support/watched.rs")).unwrap();
    let entry = &watched[watched.find("\"RUNTIME_CRATE\"").unwrap()..];
    let roots = &entry[entry.find("&[").unwrap() + 2..entry.find(']').unwrap()];
    let embedded: Vec<&str> = roots
        .split(',')
        .map(|r| r.trim().trim_matches('"'))
        .filter(|r| !r.is_empty())
        .collect();
    let script = fs::read_to_string(root.join(STAGE_SCRIPT)).unwrap();
    let staged = script
        .lines()
        .find_map(|l| l.strip_prefix("PARTS=(")?.strip_suffix(')'))
        .unwrap();
    assert_eq!(staged.split_whitespace().collect::<Vec<_>>(), embedded);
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
