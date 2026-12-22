use super::*;

#[test]
fn test_basic_parse() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();

    let file = db.set_source_text(uri, "fn main() {}".to_string());

    let program = db.get_program(file);
    assert_eq!(program.items.len(), 1);

    // Verify it's a function
    if let parser::Item::Function { decl: func, .. } = &program.items[0] {
        assert_eq!(func.name, "main");
    } else {
        panic!("Expected function item");
    }
}

#[test]
fn test_incremental_update() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();

    // Initial parse
    let file1 = db.set_source_text(uri.clone(), "fn foo() {}".to_string());
    let program1 = db.get_program(file1);
    assert_eq!(program1.items.len(), 1);

    // Update source - creates a new SourceFile input
    let file2 = db.set_source_text(uri, "fn foo() {}\nfn bar() {}".to_string());
    let program2 = db.get_program(file2);
    assert_eq!(program2.items.len(), 2);
}

#[test]
fn test_memoization() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();

    let file = db.set_source_text(uri, "fn main() {}".to_string());

    // First parse
    let program1 = db.get_program(file);

    // Second parse (should be memoized - same pointer)
    let program2 = db.get_program(file);

    // Should return the same reference (memoized)
    assert!(std::ptr::eq(program1, program2));
}

#[test]
fn test_parse_error_handling() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();

    // Invalid syntax
    let file = db.set_source_text(uri, "fn }}}".to_string());

    // Should not panic, should return empty program
    let program = db.get_program(file);
    assert_eq!(program.items.len(), 0);
}

#[test]
fn test_extract_imports() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();

    let file = db.set_source_text(uri, "use std.fs\nuse std.http\nfn main() {}".to_string());

    let imports = db.get_imports(file);

    // For now, imports are empty until we implement resolution
    // But the function should not crash
    assert_eq!(imports.len(), 0);
}
