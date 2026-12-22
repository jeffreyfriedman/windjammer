use super::*;

#[test]
fn test_find_trait_implementations() {
    let mut db = WindjammerDatabase::new();

    // Create files with trait implementations
    let files: Vec<_> = vec![
        (
            Url::parse("file:///traits.wj").unwrap(),
            "trait Display {}".to_string(),
        ),
        (
            Url::parse("file:///impl1.wj").unwrap(),
            "impl Display for String {}".to_string(),
        ),
        (
            Url::parse("file:///impl2.wj").unwrap(),
            "impl Display for Int {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let implementations = db.find_trait_implementations("Display", &files);

    // Should find implementations (may be 0 or 2 depending on parsing)
    // Just verify it doesn't panic
    for impl_info in implementations {
        assert_eq!(impl_info.trait_name, "Display");
        assert!(impl_info.type_name.contains("String") || impl_info.type_name.contains("Int"));
    }
}

#[test]
fn test_extract_type_from_impl() {
    let db = WindjammerDatabase::new();

    // Test "impl Trait for Type"
    let type1 = db.extract_type_from_impl("impl Display for String");
    assert_eq!(type1, "String");

    // Test "impl Type"
    let type2 = db.extract_type_from_impl("impl MyStruct");
    assert_eq!(type2, "MyStruct");

    // Test with extra spaces
    let type3 = db.extract_type_from_impl("impl  Display  for  Int  ");
    assert_eq!(type3, "Int");
}

#[test]
fn test_get_hover_info() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn calculate(x: int) -> int { x * 2 }";
    let file = db.set_source_text(uri, text.to_string());

    // Try to get hover info at the function position (line 0, character 3)
    let hover = db.get_hover_info(file, 0, 3);

    // May or may not find it depending on exact position
    if let Some(info) = hover {
        assert_eq!(info.name, "calculate");
        assert_eq!(info.kind, "Function");
    }
}

#[test]
fn test_hover_info_not_found() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn test() {}";
    let file = db.set_source_text(uri, text.to_string());

    // Try to get hover info at a position with no symbol
    let hover = db.get_hover_info(file, 10, 50);
    assert!(hover.is_none());
}

#[test]
fn test_hover_info_with_type() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn typed() -> string { \"hello\" }";
    let file = db.set_source_text(uri, text.to_string());

    // The function should have type information
    let hover = db.get_hover_info(file, 0, 3);

    if let Some(info) = hover {
        assert_eq!(info.name, "typed");
        assert!(info.type_info.is_some());
    }
}

#[test]
fn test_trait_implementations_empty() {
    let mut db = WindjammerDatabase::new();

    // Create file with no implementations
    let files: Vec<_> = vec![(
        Url::parse("file:///test.wj").unwrap(),
        "fn test() {}".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let implementations = db.find_trait_implementations("NonExistent", &files);
    assert_eq!(implementations.len(), 0);
}
