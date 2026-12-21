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

#[test]
fn error_code_text_for_the_edit_rules_is_current() {
    let src = read("src/error_codes.rs");
    // each code's block runs to the next `code:` line
    let block = |code: &str| -> String {
        let start = src
            .find(&format!("code: \"{code}\""))
            .unwrap_or_else(|| panic!("{code} missing"));
        let rest = &src[start..];
        rest[..rest[10..].find("code: \"").map_or(rest.len(), |i| i + 10)].to_string()
    };
    let wj0211 = block("WJ0211");
    assert!(
        !wj0211.contains("Changing a parameter changes the caller's variable"),
        "WJ0211 keeps the old model"
    );
    assert!(
        wj0211.contains("`edit`"),
        "WJ0211 does not say it is about `edit` parameters"
    );
    let wj0212 = block("WJ0212");
    assert!(
        !wj0212.contains("iter_mut"),
        "WJ0212 still advises iter_mut"
    );
    assert!(
        wj0212.contains("fn(edit"),
        "WJ0212 does not describe `fn(edit T)` function types"
    );
    let wj0219 = block("WJ0219");
    assert!(
        wj0219.contains("receiver"),
        "WJ0219 does not cover a receiver that reaches an `edit` argument's place"
    );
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
