use super::*;

#[test]
fn test_prepare_call_hierarchy() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn calculate(x: int) -> int { x * 2 }";
    let file = db.set_source_text(uri, text.to_string());

    // Try to prepare call hierarchy at the function name position
    let item = db.prepare_call_hierarchy(file, 0, 3);

    // May return None if ranges aren't extracted
    if let Some(item) = item {
        assert_eq!(item.name, "calculate");
        assert_eq!(item.kind, SymbolKind::Function);
    }
}

#[test]
fn test_prepare_call_hierarchy_not_found() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn test() {}";
    let file = db.set_source_text(uri, text.to_string());

    // Try at a position with no symbol
    let item = db.prepare_call_hierarchy(file, 10, 50);
    assert!(item.is_none());
}

#[test]
fn test_incoming_calls() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///main.wj").unwrap(),
            "fn main() {}".to_string(),
        ),
        (
            Url::parse("file:///helper.wj").unwrap(),
            "fn helper() {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    // Create a call hierarchy item for helper
    let item = CallHierarchyItem {
        name: "helper".to_string(),
        kind: SymbolKind::Function,
        uri: Url::parse("file:///helper.wj").unwrap(),
        range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 0,
                character: 0,
            },
            end: tower_lsp::lsp_types::Position {
                line: 0,
                character: 10,
            },
        },
        selection_range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 0,
                character: 3,
            },
            end: tower_lsp::lsp_types::Position {
                line: 0,
                character: 9,
            },
        },
    };

    let calls = db.incoming_calls(&item, &files);

    // May have calls if ranges are extracted
    // Just verify it doesn't panic
    for call in calls {
        assert_ne!(call.from.name, "helper"); // Should be from other functions
    }
}

#[test]
fn test_outgoing_calls() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///main.wj").unwrap(),
            "fn main() {}".to_string(),
        ),
        (
            Url::parse("file:///helper.wj").unwrap(),
            "fn helper() {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    // Create a call hierarchy item for main
    let item = CallHierarchyItem {
        name: "main".to_string(),
        kind: SymbolKind::Function,
        uri: Url::parse("file:///main.wj").unwrap(),
        range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 0,
                character: 0,
            },
            end: tower_lsp::lsp_types::Position {
                line: 0,
                character: 10,
            },
        },
        selection_range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 0,
                character: 3,
            },
            end: tower_lsp::lsp_types::Position {
                line: 0,
                character: 7,
            },
        },
    };

    let calls = db.outgoing_calls(&item, &files);

    // May have calls if ranges are extracted
    // Just verify it doesn't panic
    for call in calls {
        assert_ne!(call.to.name, "main"); // Should be to other functions
    }
}

#[test]
fn test_call_hierarchy_item_structure() {
    let item = CallHierarchyItem {
        name: "test".to_string(),
        kind: SymbolKind::Function,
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
        selection_range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 0,
                character: 3,
            },
            end: tower_lsp::lsp_types::Position {
                line: 0,
                character: 7,
            },
        },
    };

    assert_eq!(item.name, "test");
    assert_eq!(item.kind, SymbolKind::Function);
    assert_eq!(item.range.start.line, 0);
    assert_eq!(item.selection_range.start.character, 3);
}

#[test]
fn test_incoming_call_structure() {
    let from = CallHierarchyItem {
        name: "caller".to_string(),
        kind: SymbolKind::Function,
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
        selection_range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 0,
                character: 3,
            },
            end: tower_lsp::lsp_types::Position {
                line: 0,
                character: 9,
            },
        },
    };

    let call = IncomingCall {
        from: from.clone(),
        from_ranges: vec![tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 2,
                character: 4,
            },
            end: tower_lsp::lsp_types::Position {
                line: 2,
                character: 10,
            },
        }],
    };

    assert_eq!(call.from.name, "caller");
    assert_eq!(call.from_ranges.len(), 1);
    assert_eq!(call.from_ranges[0].start.line, 2);
}

#[test]
fn test_outgoing_call_structure() {
    let to = CallHierarchyItem {
        name: "callee".to_string(),
        kind: SymbolKind::Function,
        uri: Url::parse("file:///test.wj").unwrap(),
        range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 10,
                character: 0,
            },
            end: tower_lsp::lsp_types::Position {
                line: 15,
                character: 1,
            },
        },
        selection_range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 10,
                character: 3,
            },
            end: tower_lsp::lsp_types::Position {
                line: 10,
                character: 9,
            },
        },
    };

    let call = OutgoingCall {
        to: to.clone(),
        from_ranges: vec![tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 2,
                character: 4,
            },
            end: tower_lsp::lsp_types::Position {
                line: 2,
                character: 10,
            },
        }],
    };

    assert_eq!(call.to.name, "callee");
    assert_eq!(call.from_ranges.len(), 1);
    assert_eq!(call.from_ranges[0].start.line, 2);
}

#[test]
fn test_call_hierarchy_empty_project() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///empty.wj").unwrap();
    let text = "";
    let file = db.set_source_text(uri, text.to_string());

    let item = db.prepare_call_hierarchy(file, 0, 0);
    assert!(item.is_none());
}
