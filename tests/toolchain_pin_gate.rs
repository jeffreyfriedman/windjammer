//! Toolchain pin gate: `rust-toolchain.toml` pins the compiler repo to one exact stable release
//! (owner decision 2026-12-15). `stable`, `beta`, `nightly*` and a partial version such as `1.100`
//! all move under us, so each is refused. The repo's scripts need clippy and rustfmt, and the
//! wasm gates need both wasm targets; the pin must carry them.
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
    let Some(tc) = doc.get("toolchain") else { return vec!["no [toolchain] table".into()] };
    let mut out = Vec::new();
    match tc.get("channel").and_then(|c| c.as_str()) {
        None => out.push("no channel".into()),
        Some(c) => {
            let parts: Vec<&str> = c.split('.').collect();
            let exact = parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
            if !exact {
                out.push(format!("channel {c:?} is not an exact stable version such as \"1.100.1\" (stable, beta, nightly and partial versions float)"));
            }
        }
    }
    let list = |key: &str| -> Vec<String> {
        tc.get(key).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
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
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{} must exist: {e}", path.display()));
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
        assert!(body.contains(&format!("Rust {channel}")), "{doc_file} must state the pinned toolchain `Rust {channel}`");
    }
}

// Must-fail fixtures: each bad pin has to be refused, or the gate checks nothing.

const GOOD: &str = "[toolchain]\nchannel = \"1.100.1\"\ncomponents = [\"clippy\", \"rustfmt\"]\ntargets = [\"wasm32-unknown-unknown\", \"wasm32-wasip1\"]\n";

#[test]
fn fixture_good_pin_passes() {
    assert_eq!(pin_problems(GOOD), Vec::<String>::new());
}

#[test]
fn fixture_floating_or_partial_channels_fail() {
    for bad in ["stable", "beta", "nightly", "nightly-2026-09-01", "1.100", "1", "1.100.1-beta", "1.100.x", ""] {
        let text = GOOD.replace("1.100.1", bad);
        assert!(!pin_problems(&text).is_empty(), "channel {bad:?} must be refused");
    }
}

#[test]
fn fixture_missing_pieces_fail() {
    assert!(!pin_problems("").is_empty(), "empty file");
    assert!(!pin_problems("[toolchain]\n").is_empty(), "no channel");
    assert!(!pin_problems("[toolchain\nchannel =").is_empty(), "invalid TOML");
    assert!(!pin_problems(&GOOD.replace("\"clippy\", ", "")).is_empty(), "no clippy");
    assert!(!pin_problems(&GOOD.replace(", \"rustfmt\"", "")).is_empty(), "no rustfmt");
    assert!(!pin_problems(&GOOD.replace("\"wasm32-wasip1\"", "")).is_empty(), "no wasip1 target");
}
