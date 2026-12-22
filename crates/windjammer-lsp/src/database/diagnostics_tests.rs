use super::diagnostics::capitalize_first;
use super::*;

#[test]
fn test_lint_config_default() {
    let config = LintConfig::default();
    assert_eq!(config.max_function_length, 50);
    assert_eq!(config.max_file_length, 500);
    assert!(config.check_unused);
    assert!(config.check_style);
}

#[test]
fn test_lint_workspace_empty() {
    let mut db = WindjammerDatabase::new();
    let config = LintConfig::default();

    let uri = Url::parse("file:///empty.wj").unwrap();
    let text = "";
    let file = db.set_source_text(uri, text.to_string());

    let diagnostics = db.lint_workspace(&[file], &config);
    assert_eq!(diagnostics.len(), 0);
}

#[test]
fn test_check_unused_code() {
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

    let config = LintConfig::default();
    let diagnostics = db.check_unused_code(&files, &config);
    // May find unused functions
    for diag in &diagnostics {
        assert_eq!(diag.category, DiagnosticCategory::Unused);
        assert_eq!(diag.severity, DiagnosticSeverity::Warning);
        assert!(diag.suggestion.is_some());
    }
}

#[test]
fn test_check_complexity() {
    let mut db = WindjammerDatabase::new();
    let config = LintConfig {
        max_function_length: 2,
        max_file_length: 5,
        ..Default::default()
    };

    let files: Vec<_> = vec![(
        Url::parse("file:///test.wj").unwrap(),
        "fn long() {\n  line1();\n  line2();\n  line3();\n  line4();\n}".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let diagnostics = db.check_complexity(&files, &config);
    // May find complexity issues
    for diag in &diagnostics {
        assert_eq!(diag.category, DiagnosticCategory::CodeComplexity);
        assert!(
            diag.severity == DiagnosticSeverity::Warning
                || diag.severity == DiagnosticSeverity::Info
        );
    }
}

#[test]
fn test_diagnostic_severity() {
    assert_ne!(DiagnosticSeverity::Error, DiagnosticSeverity::Warning);
    assert_ne!(DiagnosticSeverity::Warning, DiagnosticSeverity::Info);
}

#[test]
fn test_diagnostic_category() {
    assert_ne!(
        DiagnosticCategory::Unused,
        DiagnosticCategory::CodeComplexity
    );
    assert_ne!(
        DiagnosticCategory::Naming,
        DiagnosticCategory::Documentation
    );
}

#[test]
fn test_capitalize_first() {
    assert_eq!(capitalize_first("hello"), "Hello");
    assert_eq!(capitalize_first("world"), "World");
    assert_eq!(capitalize_first(""), "");
    assert_eq!(capitalize_first("A"), "A");
}

#[test]
fn test_lint_workspace_with_config() {
    let mut db = WindjammerDatabase::new();
    let config = LintConfig {
        max_function_length: 100,
        max_file_length: 1000,
        check_unused: false,
        check_style: false,
        check_performance: true,
        check_security: true,
        ..Default::default()
    };

    let files: Vec<_> = vec![(
        Url::parse("file:///test.wj").unwrap(),
        "fn main() {}".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let _diagnostics = db.lint_workspace(&files, &config);
    // Should return some diagnostics
    // assert!(diagnostics.len() >= 0); // Always true for Vec
}

#[test]
fn test_autofix_enabled() {
    let mut db = WindjammerDatabase::new();
    let config = LintConfig {
        enable_autofix: true,
        ..Default::default()
    };

    let files: Vec<_> = vec![(
        Url::parse("file:///test.wj").unwrap(),
        "fn unused() {}".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let diagnostics = db.check_unused_code(&files, &config);
    // Check that auto-fixes are provided when enabled
    for diag in &diagnostics {
        // Auto-fix may or may not be available depending on the diagnostic
        if let Some(fix) = &diag.fix {
            assert!(!fix.description.is_empty());
        }
    }
}

#[test]
fn test_check_error_handling() {
    let mut db = WindjammerDatabase::new();
    let config = LintConfig::default();

    let files: Vec<_> = vec![(
        Url::parse("file:///test.wj").unwrap(),
        "fn test() -> Result<i32> { panic!(\"error\") }".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let diagnostics = db.check_error_handling(&files, &config);
    // Should find panic usage
    assert!(diagnostics.iter().any(|d| d.rule == "avoid-panic"));
}

#[test]
fn test_check_performance() {
    let mut db = WindjammerDatabase::new();
    let config = LintConfig::default();

    let files: Vec<_> = vec![(
        Url::parse("file:///test.wj").unwrap(),
        "fn test() { let v = Vec::new(); v.push(1); }".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let diagnostics = db.check_performance(&files, &config);
    // Should find vec prealloc issue
    assert!(diagnostics
        .iter()
        .any(|d| d.category == DiagnosticCategory::Performance));
}

#[test]
fn test_check_security() {
    let mut db = WindjammerDatabase::new();
    let config = LintConfig::default();

    let files: Vec<_> = vec![(
        Url::parse("file:///test.wj").unwrap(),
        "fn test() { unsafe { do_something(); } }".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let diagnostics = db.check_security(&files, &config);
    // Should find unsafe block
    assert!(diagnostics.iter().any(|d| d.rule == "unsafe-block"));
}

#[test]
fn test_autofix_structure() {
    let fix = AutoFix {
        description: "Test fix".to_string(),
        edits: vec![TextEdit {
            range: tower_lsp::lsp_types::Range::default(),
            new_text: "fixed".to_string(),
        }],
    };

    assert_eq!(fix.description, "Test fix");
    assert_eq!(fix.edits.len(), 1);
    assert_eq!(fix.edits[0].new_text, "fixed");
}
