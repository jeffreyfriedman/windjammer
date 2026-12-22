use super::*;

#[test]
fn test_get_inlay_hints_function_with_type() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn calculate(x: int) -> int { x * 2 }";
    let file = db.set_source_text(uri, text.to_string());

    let hints = db.get_inlay_hints(file);

    // May have hints if type info is extracted
    // Just verify it doesn't panic
    for hint in hints {
        assert!(hint.label.contains(":"));
        assert_eq!(hint.kind, InlayHintKind::Type);
    }
}

#[test]
fn test_get_inlay_hints_empty_file() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///empty.wj").unwrap();
    let text = "";
    let file = db.set_source_text(uri, text.to_string());

    let hints = db.get_inlay_hints(file);

    // Empty file should have no hints
    assert_eq!(hints.len(), 0);
}

#[test]
fn test_get_inlay_hints_no_types() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn test() {}";
    let file = db.set_source_text(uri, text.to_string());

    let _hints = db.get_inlay_hints(file);

    // Function without explicit return type may have no hints
    // Just verify it doesn't panic - test passes if we get here
}

#[test]
fn test_get_parameter_hints_placeholder() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn test(x: int) {}";
    let file = db.set_source_text(uri, text.to_string());

    // Parameter hints are not yet implemented
    let hints = db.get_parameter_hints(file, 0, 0);
    assert_eq!(hints.len(), 0);
}

#[test]
fn test_inlay_hint_kind() {
    // Test that InlayHintKind enum works correctly
    assert_eq!(InlayHintKind::Type, InlayHintKind::Type);
    assert_eq!(InlayHintKind::Parameter, InlayHintKind::Parameter);
    assert_ne!(InlayHintKind::Type, InlayHintKind::Parameter);
}

#[test]
fn test_inlay_hint_structure() {
    let hint = InlayHint {
        position: tower_lsp::lsp_types::Position {
            line: 0,
            character: 10,
        },
        label: ": string".to_string(),
        kind: InlayHintKind::Type,
        tooltip: Some("Return type".to_string()),
    };

    assert_eq!(hint.position.line, 0);
    assert_eq!(hint.position.character, 10);
    assert_eq!(hint.label, ": string");
    assert_eq!(hint.kind, InlayHintKind::Type);
    assert_eq!(hint.tooltip, Some("Return type".to_string()));
}

#[test]
fn test_inlay_hints_multiple_functions() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = r#"
fn add(a: int, b: int) -> int { a + b }
fn greet(name: string) -> string { "Hello" }
"#;
    let file = db.set_source_text(uri, text.to_string());

    let hints = db.get_inlay_hints(file);

    // May have hints for both functions if types are extracted
    // Just verify structure is correct
    for hint in hints {
        assert!(hint.label.starts_with(":"));
        assert_eq!(hint.kind, InlayHintKind::Type);
        assert!(hint.tooltip.is_some());
    }
}
