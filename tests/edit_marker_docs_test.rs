//! The spec, the error-code explanations and the guide describe the `edit` marker as built (review finding 5 of
//! the first edit-marker review): no sentence of the old `mut` parameter model may survive, and the new rules
//! must be written down where a reader looks for them.

use std::path::Path;

fn read(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The paragraph of one spec rule (a line starting with its id).
fn rule<'a>(spec: &'a str, id: &str) -> &'a str {
    spec.lines()
        .find(|l| l.starts_with(&format!("**{id}**")))
        .unwrap_or_else(|| panic!("{id} missing"))
}

#[test]
fn spec_own_004_describes_edit_not_the_old_mut_model() {
    let spec = read("docs/spec/ownership.md");
    let r = rule(&spec, "SPEC-OWN-004");
    for stale in ["is called, never held", "is a private copy", "iter_mut"] {
        assert!(!r.contains(stale), "SPEC-OWN-004 still says {stale:?}");
    }
    for needed in ["`edit`", "WJ0218", "WJ0219", "WJ0220", "fn(edit", "|edit "] {
        assert!(r.contains(needed), "SPEC-OWN-004 does not mention {needed}");
    }
}

/// What `wj` itself says about each code: `wj explain` and the explanation in the agent index. Two lists feed them, so a
/// text updated in one alone shows up here.
#[test]
fn error_code_text_for_the_edit_rules_is_current() {
    let wj = |args: &[&std::ffi::OsStr]| {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj")).args(args).env_remove("WJ_AGENT").output().unwrap();
        assert!(o.status.success(), "wj {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let dir = tempfile::TempDir::new().unwrap();
    wj(&["agent-index".as_ref(), "-o".as_ref(), dir.path().as_ref()]);
    let index: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("errors.json")).unwrap()).unwrap();
    let mut stale = Vec::new();
    for (code, gone, needed) in [
        ("WJ0211", Some("Changing a parameter changes the caller's variable"), "`edit`"),
        ("WJ0212", Some("iter_mut"), "fn(edit"),
        ("WJ0219", None, "receiver"),
    ] {
        let explained = wj(&["explain".as_ref(), code.as_ref()]);
        let indexed = index[code]["explanation"].as_str().unwrap_or_else(|| panic!("{code} missing from the agent index"));
        for (place, text) in [("wj explain", explained.as_str()), ("agent index", indexed)] {
            if gone.is_some_and(|g| text.contains(g)) || !text.contains(needed) {
                stale.push(format!("{place} {code} keeps the old model: it needs {needed:?}, without {gone:?}"));
            }
        }
    }
    assert!(stale.is_empty(), "{}", stale.join("\n"));
}

#[test]
fn the_guide_documents_function_types_closures_and_both_codes() {
    let guide = read("docs/language-guide/edit-parameters.md");
    for needed in ["fn(edit", "|edit ", "WJ0219", "WJ0220"] {
        assert!(
            guide.contains(needed),
            "edit-parameters.md does not document {needed}"
        );
    }
}
