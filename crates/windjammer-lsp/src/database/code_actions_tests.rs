use super::*;

#[test]
fn test_extract_function_single_line() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();
    let code = "fn main() {\n    let x = 1 + 2;\n    println(x);\n}";
    let file = db.set_source_text(uri, code.to_string());

    // Select "1 + 2"
    let range = tower_lsp::lsp_types::Range {
        start: tower_lsp::lsp_types::Position {
            line: 1,
            character: 12,
        },
        end: tower_lsp::lsp_types::Position {
            line: 1,
            character: 17,
        },
    };

    let actions = db.get_code_actions(file, range);
    assert!(!actions.is_empty());

    let extract_action = actions
        .iter()
        .find(|a| a.kind == CodeActionKind::RefactorExtract);
    assert!(extract_action.is_some());

    let action = extract_action.unwrap();
    assert_eq!(action.title, "Extract function");
    assert!(action.is_preferred);
    assert_eq!(action.edits.len(), 2);
}

#[test]
fn test_extract_function_multi_line() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();
    let code = "fn main() {\n    let x = 1;\n    let y = 2;\n    println(x + y);\n}";
    let file = db.set_source_text(uri, code.to_string());

    // Select lines 2-3
    let range = tower_lsp::lsp_types::Range {
        start: tower_lsp::lsp_types::Position {
            line: 1,
            character: 4,
        },
        end: tower_lsp::lsp_types::Position {
            line: 2,
            character: 18,
        },
    };

    let actions = db.get_code_actions(file, range);
    let extract_action = actions
        .iter()
        .find(|a| a.kind == CodeActionKind::RefactorExtract);
    assert!(extract_action.is_some());
}

#[test]
fn test_extract_function_empty_selection() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();
    let code = "fn main() {\n    let x = 1;\n}";
    let file = db.set_source_text(uri, code.to_string());

    // Empty selection
    let range = tower_lsp::lsp_types::Range {
        start: tower_lsp::lsp_types::Position {
            line: 1,
            character: 4,
        },
        end: tower_lsp::lsp_types::Position {
            line: 1,
            character: 4,
        },
    };

    let actions = db.get_code_actions(file, range);
    // Should not offer extract function for empty selection
    let extract_action = actions
        .iter()
        .find(|a| a.kind == CodeActionKind::RefactorExtract);
    assert!(extract_action.is_none());
}

#[test]
fn test_code_action_kind() {
    assert_ne!(CodeActionKind::QuickFix, CodeActionKind::RefactorExtract);
    assert_ne!(
        CodeActionKind::RefactorInline,
        CodeActionKind::RefactorRename
    );
}

#[test]
fn test_code_action_structure() {
    let action = CodeAction {
        title: "Test action".to_string(),
        kind: CodeActionKind::QuickFix,
        edits: vec![],
        is_preferred: false,
    };

    assert_eq!(action.title, "Test action");
    assert_eq!(action.kind, CodeActionKind::QuickFix);
    assert!(!action.is_preferred);
}
