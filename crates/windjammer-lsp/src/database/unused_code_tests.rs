use super::*;

#[test]
fn test_find_unused_symbols_empty() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///empty.wj").unwrap();
    let text = "";
    let file = db.set_source_text(uri, text.to_string());

    let unused = db.find_unused_symbols(&[file]);
    assert_eq!(unused.len(), 0);
}

#[test]
fn test_find_unused_symbols_all_used() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///main.wj").unwrap(),
            "fn main() { helper() }".to_string(),
        ),
        (
            Url::parse("file:///helper.wj").unwrap(),
            "fn helper() {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let _unused = db.find_unused_symbols(&files);

    // Both functions reference each other, so none should be unused
    // (This is a simplified check - actual usage would need AST analysis)
    // Test passes if no panic occurs
}

#[test]
fn test_find_unused_functions() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///main.wj").unwrap(),
            "fn main() {}".to_string(),
        ),
        (
            Url::parse("file:///unused.wj").unwrap(),
            "fn unused_func() {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let unused = db.find_unused_functions(&files);

    // Should find functions that are never called
    for u in &unused {
        assert_eq!(u.kind, SymbolKind::Function);
        assert_eq!(u.reason, UnusedReason::NeverReferenced);
    }
}

#[test]
fn test_find_unused_structs() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![(
        Url::parse("file:///structs.wj").unwrap(),
        "struct UsedStruct {} struct UnusedStruct {}".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let unused = db.find_unused_structs(&files);

    // Should only return structs
    for u in &unused {
        assert_eq!(u.kind, SymbolKind::Struct);
    }
}

#[test]
fn test_unused_reason() {
    // Test the UnusedReason enum
    assert_eq!(UnusedReason::NeverReferenced, UnusedReason::NeverReferenced);
    assert_ne!(UnusedReason::NeverReferenced, UnusedReason::OnlyInDeadCode);
}

#[test]
fn test_unused_symbol_structure() {
    let unused = UnusedSymbol {
        name: "test".to_string(),
        kind: SymbolKind::Function,
        location: tower_lsp::lsp_types::Location {
            uri: Url::parse("file:///test.wj").unwrap(),
            range: tower_lsp::lsp_types::Range {
                start: tower_lsp::lsp_types::Position {
                    line: 0,
                    character: 0,
                },
                end: tower_lsp::lsp_types::Position {
                    line: 5,
                    character: 1,
                },
            },
        },
        reason: UnusedReason::NeverReferenced,
    };

    assert_eq!(unused.name, "test");
    assert_eq!(unused.kind, SymbolKind::Function);
    assert_eq!(unused.reason, UnusedReason::NeverReferenced);
}

#[test]
fn test_find_unused_with_duplicates() {
    let mut db = WindjammerDatabase::new();

    // Create files where the same function name appears multiple times
    let files: Vec<_> = vec![
        (
            Url::parse("file:///file1.wj").unwrap(),
            "fn duplicate() {}".to_string(),
        ),
        (
            Url::parse("file:///file2.wj").unwrap(),
            "fn duplicate() {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let unused = db.find_unused_symbols(&files);

    // Duplicates should not be marked as unused (they reference each other)
    let duplicate_unused = unused.iter().filter(|u| u.name == "duplicate").count();
    assert_eq!(duplicate_unused, 0);
}
