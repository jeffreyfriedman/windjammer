//! Toolchain pin gate: `rust-toolchain.toml` pins the compiler repo to one exact stable release
//! (owner decision 2026-12-15). `stable`, `beta`, `nightly*` and a partial version such as `1.100`
//! all move under us, so each is refused. The repo's scripts need clippy and rustfmt, and the
//! wasm gates need both wasm targets; the pin must carry them. The workspace's `rust-version` is the same
//! release (owner decision 2026-12-22), so the two move together.
//! Run: `cargo test --test toolchain_pin_gate`

use std::path::PathBuf;

const REQUIRED_COMPONENTS: [&str; 2] = ["clippy", "rustfmt"];
const REQUIRED_TARGETS: [&str; 2] = ["wasm32-unknown-unknown", "wasm32-wasip1"];

/// Every way `text` (the contents of a rust-toolchain.toml) fails to be an exact stable pin.
fn pin_problems(text: &str) -> Vec<String> {
    let doc: toml::Value = match text.parse() {
        Ok(v) => v,
        Err(e) => return vec![format!("not valid TOML: {e}")],
    };
    let Some(tc) = doc.get("toolchain") else {
        return vec!["no [toolchain] table".into()];
    };
    let mut out = Vec::new();
    match tc.get("channel").and_then(|c| c.as_str()) {
        None => out.push("no channel".into()),
        Some(c) => {
            let parts: Vec<&str> = c.split('.').collect();
            let exact = parts.len() == 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
            if !exact {
                out.push(format!("channel {c:?} is not an exact stable version such as \"1.100.1\" (stable, beta, nightly and partial versions float)"));
            }
        }
    }
    let list = |key: &str| -> Vec<String> {
        tc.get(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    for c in REQUIRED_COMPONENTS {
        if !list("components").iter().any(|x| x == c) {
            out.push(format!("component {c} is missing"));
        }
    }
    for t in REQUIRED_TARGETS {
        if !list("targets").iter().any(|x| x == t) {
            out.push(format!("target {t} is missing"));
        }
    }
    out
}

#[test]
fn the_repo_pins_an_exact_stable_toolchain() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("rust-toolchain.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} must exist: {e}", path.display()));
    let problems = pin_problems(&text);
    assert!(problems.is_empty(), "rust-toolchain.toml: {problems:#?}");
}

#[test]
fn the_pin_is_the_one_the_docs_state() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
    let doc: toml::Value = text.parse().unwrap();
    let channel = doc["toolchain"]["channel"].as_str().unwrap().to_string();
    for doc_file in ["README.md", "CONTRIBUTING.md"] {
        let body = std::fs::read_to_string(root.join(doc_file)).unwrap();
        assert!(
            body.contains(&format!("Rust {channel}")),
            "{doc_file} must state the pinned toolchain `Rust {channel}`"
        );
    }
}

/// Every way the manifest `text` (named `name`) declares a minimum Rust other than the pinned channel `pin`.
/// The root manifest must state it in `[workspace.package]`; a crate either inherits it or states none.
fn rust_version_problems(name: &str, text: &str, pin: &str) -> Vec<String> {
    let doc: toml::Value = match text.parse() {
        Ok(v) => v,
        Err(e) => return vec![format!("{name}: not valid TOML: {e}")],
    };
    let mut out = Vec::new();
    if let Some(ws) = doc.get("workspace").filter(|w| w.get("members").is_some()) {
        match ws.get("package").and_then(|p| p.get("rust-version")).and_then(|v| v.as_str()) {
            None => out.push(format!("{name}: [workspace.package] has no rust-version (it must be \"{pin}\", the rust-toolchain.toml channel)")),
            Some(v) if v != pin => out.push(format!("{name}: rust-version {v:?} is not the rust-toolchain.toml channel {pin:?}")),
            Some(_) => {}
        }
    }
    if let Some(v) = doc.get("package").and_then(|p| p.get("rust-version")) {
        let inherited = v.get("workspace").and_then(|w| w.as_bool()) == Some(true);
        if !inherited && v.as_str() != Some(pin) {
            out.push(format!("{name}: [package] rust-version {v} is neither inherited (`rust-version.workspace = true`) nor {pin:?}"));
        }
    }
    out
}

#[test]
fn the_declared_minimum_rust_is_the_pin() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let pin = pinned_channel();
    let mut manifests = vec!["Cargo.toml".to_string()];
    for entry in std::fs::read_dir(root.join("crates")).unwrap() {
        let entry = entry.unwrap();
        if entry.path().join("Cargo.toml").is_file() {
            manifests.push(format!("crates/{}/Cargo.toml", entry.file_name().to_string_lossy()));
        }
    }
    manifests.sort();
    assert!(manifests.len() > 1, "no crate manifests found under crates/");
    let problems: Vec<String> =
        manifests.iter().flat_map(|m| rust_version_problems(m, &std::fs::read_to_string(root.join(m)).unwrap(), &pin)).collect();
    assert!(problems.is_empty(), "rust-version and rust-toolchain.toml must name one release: {problems:#?}");
}

/// The pinned channel, read from rust-toolchain.toml.
fn pinned_channel() -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
    let doc: toml::Value = text.parse().unwrap();
    doc["toolchain"]["channel"].as_str().unwrap().to_string()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Every way a workflow file (its `text`) undoes or contradicts the pin `pin`:
/// - `rustup override set` or `rustup default` in a step (an override beats rust-toolchain.toml);
/// - `cargo +<toolchain>` (same);
/// - `actions-rust-lang/setup-rust-toolchain` without `override: false` (the action's default, `override: true`,
///   runs `rustup override set`);
/// - a hardcoded `toolchain: X.Y.Z` that is not the pin;
/// - `RUSTUP_TOOLCHAIN` set to anything but the pin or a matrix leg's own channel, in a step's or a job's `env:` or
///   through `$GITHUB_ENV` (it beats rust-toolchain.toml, so `RUSTUP_TOOLCHAIN: nightly` would silently undo the pin);
/// - `toolchain: ${{ matrix.* }}` without a `RUSTUP_TOOLCHAIN` in the file (the install alone would not change which
///   toolchain cargo runs: the pin file wins unless RUSTUP_TOOLCHAIN is set).
fn workflow_problems(name: &str, text: &str, pin: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let is_comment = |l: &str| l.trim_start().starts_with('#');
    let has_rustup_env = lines
        .iter()
        .any(|l| !is_comment(l) && l.contains("RUSTUP_TOOLCHAIN"));
    for (i, l) in lines.iter().enumerate() {
        if is_comment(l) {
            continue;
        }
        let at = format!("{name}:{}", i + 1);
        if l.contains("rustup override set") || l.contains("rustup default") {
            out.push(format!(
                "{at}: `{}` overrides rust-toolchain.toml",
                l.trim()
            ));
        }
        if l.contains("cargo +") {
            out.push(format!(
                "{at}: `{}` overrides rust-toolchain.toml",
                l.trim()
            ));
        }
        if l.contains("actions-rust-lang/setup-rust-toolchain") {
            let mut ok = false;
            for next in &lines[i + 1..] {
                let t = next.trim();
                if t.is_empty() || is_comment(next) {
                    continue;
                }
                // The step ends at the next list item at this level, or at a dedent.
                if indent(next) < indent(l) || (t.starts_with("- ") && indent(next) <= indent(l)) {
                    break;
                }
                if t.replace(' ', "") == "override:false" {
                    ok = true;
                    break;
                }
            }
            if !ok {
                out.push(format!("{at}: setup-rust-toolchain needs `override: false` (its default override runs `rustup override set`)"));
            }
        }
        if let Some(v) = rustup_toolchain_value(l) {
            if v != pin && !v.contains("matrix.") {
                out.push(format!("{at}: RUSTUP_TOOLCHAIN={v} overrides rust-toolchain.toml (only the pin {pin} or a matrix leg's channel may be set)"));
            }
        }
        let key = "toolchain:";
        if let Some(v) = l.trim_start().strip_prefix(key) {
            let v = v.trim().trim_matches('"').trim_matches('\'');
            let looks_versioned =
                v.split('.').count() == 3 && v.bytes().all(|b| b.is_ascii_digit() || b == b'.');
            if looks_versioned && v != pin {
                out.push(format!("{at}: hardcoded {key} {v} is not the pin {pin}"));
            }
            if v.contains("matrix.") && !has_rustup_env {
                out.push(format!("{at}: `toolchain: {v}` installs a channel but cargo keeps running the pin unless the file sets RUSTUP_TOOLCHAIN"));
            }
        }
    }
    out
}

/// The value a line gives `RUSTUP_TOOLCHAIN` (`RUSTUP_TOOLCHAIN: v` in an `env:` map, or `RUSTUP_TOOLCHAIN=v`
/// written to `$GITHUB_ENV`), or `None` when the line sets nothing. A `${{ .. }}` expression is kept whole.
fn rustup_toolchain_value(line: &str) -> Option<String> {
    let at = line.find("RUSTUP_TOOLCHAIN")?;
    let rest = line[at + "RUSTUP_TOOLCHAIN".len()..].trim_start();
    let rest = rest
        .strip_prefix(':')
        .or_else(|| rest.strip_prefix('='))?
        .trim_start()
        .trim_start_matches(['"', '\'']);
    let v = if rest.starts_with("${{") {
        rest.find("}}").map_or(rest, |e| &rest[..e + 2])
    } else {
        rest.split(|c: char| c.is_whitespace() || c == '"' || c == '\'')
            .next()
            .unwrap_or("")
    };
    Some(v.to_string())
}

/// Every way a Dockerfile builds on something other than the pinned toolchain.
fn dockerfile_problems(name: &str, text: &str, pin: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, l) in text.lines().enumerate() {
        let t = l.trim();
        if !t.to_ascii_uppercase().starts_with("FROM ") {
            continue;
        }
        let image = t.split_whitespace().nth(1).unwrap_or("");
        if let Some(tag) = image.strip_prefix("rust:") {
            let version = tag.split('-').next().unwrap_or("");
            if version != pin {
                out.push(format!("{name}:{}: `{t}` is not rust:{pin}", i + 1));
            }
        }
    }
    out
}

fn scan_ci_files(root: &std::path::Path, pin: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(root.join(".github/workflows"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("yml" | "yaml")))
        .collect();
    files.sort();
    assert!(
        !files.is_empty(),
        "no workflows found under .github/workflows"
    );
    for f in files {
        let name = format!(
            ".github/workflows/{}",
            f.file_name().unwrap().to_string_lossy()
        );
        out.extend(workflow_problems(
            &name,
            &std::fs::read_to_string(&f).unwrap(),
            pin,
        ));
    }
    let dockerfile =
        std::fs::read_to_string(root.join("Dockerfile")).expect("Dockerfile must exist");
    out.extend(dockerfile_problems("Dockerfile", &dockerfile, pin));
    out
}

#[test]
fn workflows_and_dockerfile_run_the_pinned_toolchain() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let problems = scan_ci_files(&root, &pinned_channel());
    assert!(
        problems.is_empty(),
        "CI files contradict rust-toolchain.toml: {problems:#?}"
    );
}

// Must-fail fixtures: each bad pin has to be refused, or the gate checks nothing.

const GOOD: &str = "[toolchain]\nchannel = \"1.100.1\"\ncomponents = [\"clippy\", \"rustfmt\"]\ntargets = [\"wasm32-unknown-unknown\", \"wasm32-wasip1\"]\n";

#[test]
fn fixture_good_pin_passes() {
    assert_eq!(pin_problems(GOOD), Vec::<String>::new());
}

#[test]
fn fixture_floating_or_partial_channels_fail() {
    for bad in [
        "stable",
        "beta",
        "nightly",
        "nightly-2026-09-01",
        "1.100",
        "1",
        "1.100.1-beta",
        "1.100.x",
        "",
    ] {
        let text = GOOD.replace("1.100.1", bad);
        assert!(
            !pin_problems(&text).is_empty(),
            "channel {bad:?} must be refused"
        );
    }
}

#[test]
fn fixture_missing_pieces_fail() {
    assert!(!pin_problems("").is_empty(), "empty file");
    assert!(!pin_problems("[toolchain]\n").is_empty(), "no channel");
    assert!(
        !pin_problems("[toolchain\nchannel =").is_empty(),
        "invalid TOML"
    );
    assert!(
        !pin_problems(&GOOD.replace("\"clippy\", ", "")).is_empty(),
        "no clippy"
    );
    assert!(
        !pin_problems(&GOOD.replace(", \"rustfmt\"", "")).is_empty(),
        "no rustfmt"
    );
    assert!(
        !pin_problems(&GOOD.replace("\"wasm32-wasip1\"", "")).is_empty(),
        "no wasip1 target"
    );
}

const PIN: &str = "1.100.1";

#[test]
fn fixture_rust_version_other_than_the_pin_fails() {
    for bad in [
        "[workspace]\nmembers = [\".\"]\n[workspace.package]\nrust-version = \"1.90\"\n",
        "[workspace]\nmembers = [\".\"]\n[workspace.package]\nrust-version = \"1.100\"\n",
        "[workspace]\nmembers = [\".\"]\n[workspace.package]\nrust-version = \"1.101.0\"\n",
        "[workspace]\nmembers = [\".\"]\n[workspace.package]\nversion = \"0.1.0\"\n",
        "[package]\nname = \"a\"\nrust-version = \"1.90\"\n",
        "[package\n",
    ] {
        assert!(!rust_version_problems("Cargo.toml", bad, PIN).is_empty(), "must be refused:\n{bad}");
    }
}

#[test]
fn fixture_rust_version_at_the_pin_passes() {
    for good in [
        "[workspace]\nmembers = [\".\"]\n[workspace.package]\nrust-version = \"1.100.1\"\n[package]\nname = \"a\"\nrust-version.workspace = true\n",
        "[package]\nname = \"a\"\nrust-version = \"1.100.1\"\n",
        "[package]\nname = \"a\"\n",
        "[workspace]\n[package]\nname = \"a-workspace-of-its-own\"\n",
    ] {
        assert_eq!(rust_version_problems("Cargo.toml", good, PIN), Vec::<String>::new(), "must pass:\n{good}");
    }
}

#[test]
fn fixture_workflow_overrides_fail() {
    for bad in [
        "    - run: rustup override set stable\n",
        "      run: rustup default nightly\n",
        "      run: cargo +nightly clippy\n",
        "    - uses: actions-rust-lang/setup-rust-toolchain@v1\n      with:\n        toolchain: stable\n",
        "    - uses: actions-rust-lang/setup-rust-toolchain@v1\n",
        "      with:\n        toolchain: 1.90.0\n",
        "      env:\n        RUSTUP_TOOLCHAIN: 1.99.0\n",
        "      with:\n        toolchain: ${{ matrix.rust }}\n",
        "    env:\n      RUSTUP_TOOLCHAIN: nightly\n",
        "    env:\n      RUSTUP_TOOLCHAIN: \"stable\"\n",
        "      run: echo \"RUSTUP_TOOLCHAIN=beta\" >> \"$GITHUB_ENV\"\n",
    ] {
        assert!(!workflow_problems("w.yml", bad, PIN).is_empty(), "must be refused:\n{bad}");
    }
}

#[test]
fn fixture_workflow_good_shapes_pass() {
    for good in [
        "    - run: cargo test\n",
        "# rustup override set stable (a comment)\n    - run: cargo test\n",
        "    - uses: actions-rust-lang/setup-rust-toolchain@v1\n      with:\n        override: false\n",
        "      with:\n        toolchain: 1.100.1\n",
        "      with:\n        toolchain: ${{ matrix.rust }}\n      run: echo \"RUSTUP_TOOLCHAIN=${{ matrix.rust }}\" >> \"$GITHUB_ENV\"\n",
        "    env:\n      RUSTUP_TOOLCHAIN: 1.100.1\n",
        "      uses: dtolnay/rust-toolchain@stable\n",
    ] {
        assert_eq!(workflow_problems("w.yml", good, PIN), Vec::<String>::new(), "must pass:\n{good}");
    }
}

#[test]
fn fixture_dockerfile_must_build_on_the_pin() {
    for bad in [
        "FROM rust:1.90 AS builder\n",
        "FROM rust:latest\n",
        "FROM rust:1.100 AS b\n",
        "from rust:1.99.0-bookworm\n",
    ] {
        assert!(
            !dockerfile_problems("Dockerfile", bad, PIN).is_empty(),
            "must be refused: {bad}"
        );
    }
    for good in [
        "FROM rust:1.100.1 AS builder\n",
        "FROM rust:1.100.1-bookworm\nFROM debian:bookworm-slim\n",
    ] {
        assert_eq!(
            dockerfile_problems("Dockerfile", good, PIN),
            Vec::<String>::new(),
            "must pass: {good}"
        );
    }
}
