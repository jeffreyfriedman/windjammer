use super::*;

#[test]
fn test_lazy_loading_initial_state() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();
    let file = db.set_source_text(uri, "fn test() {}".to_string());

    // Symbols should not be loaded initially
    assert!(!db.are_symbols_loaded(file));
    assert!(!db.are_references_loaded(file));
}

#[test]
fn test_lazy_loading_mark_loaded() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();
    let file = db.set_source_text(uri, "fn test() {}".to_string());

    // Mark as loaded
    db.mark_symbols_loaded(file);
    assert!(db.are_symbols_loaded(file));

    db.mark_references_loaded(file);
    assert!(db.are_references_loaded(file));
}

#[test]
fn test_lazy_loading_get_symbols() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();
    let file = db.set_source_text(uri, "fn test() {}".to_string());

    // Get symbols with lazy loading
    let _symbols = db.get_symbols_lazy(file);
    // assert!(symbols.len() >= 0); // Always true for Vec

    // Should be marked as loaded now
    assert!(db.are_symbols_loaded(file));
}

#[test]
fn test_lazy_loading_clear_caches() {
    let mut db = WindjammerDatabase::new();
    let uri = Url::parse("file:///test.wj").unwrap();
    let file = db.set_source_text(uri, "fn test() {}".to_string());

    db.mark_symbols_loaded(file);
    db.mark_references_loaded(file);

    assert!(db.are_symbols_loaded(file));
    assert!(db.are_references_loaded(file));

    // Clear caches
    db.clear_lazy_caches();

    assert!(!db.are_symbols_loaded(file));
    assert!(!db.are_references_loaded(file));
}

#[test]
fn test_lazy_loading_preload() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (Url::parse("file:///a.wj").unwrap(), "fn a() {}".to_string()),
        (Url::parse("file:///b.wj").unwrap(), "fn b() {}".to_string()),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    // Preload symbols
    db.preload_symbols(&files);

    // All files should have symbols loaded
    for file in &files {
        assert!(db.are_symbols_loaded(*file));
    }
}

#[test]
fn test_lazy_loading_multiple_files() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (Url::parse("file:///a.wj").unwrap(), "fn a() {}".to_string()),
        (Url::parse("file:///b.wj").unwrap(), "fn b() {}".to_string()),
        (Url::parse("file:///c.wj").unwrap(), "fn c() {}".to_string()),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    // Mark only some as loaded
    db.mark_symbols_loaded(files[0]);
    db.mark_symbols_loaded(files[2]);

    assert!(db.are_symbols_loaded(files[0]));
    assert!(!db.are_symbols_loaded(files[1]));
    assert!(db.are_symbols_loaded(files[2]));
}
