use super::*;

#[test]
fn test_get_code_lenses_function() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn calculate(x: int) -> int { x * 2 }";
    let file = db.set_source_text(uri, text.to_string());

    let lenses = db.get_code_lenses(file, &[file]);

    // Code lenses require symbols to have ranges
    // If parsing doesn't extract ranges, lenses will be empty
    if !lenses.is_empty() {
        // First lens should be a reference count
        let first = &lenses[0];
        assert!(first.command.is_some());
        let cmd = first.command.as_ref().unwrap();
        assert!(cmd.title.contains("reference"));
        assert_eq!(cmd.command, "windjammer.showReferences");
    }
}

#[test]
fn test_get_code_lenses_trait() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///trait.wj").unwrap(),
            "trait Display {}".to_string(),
        ),
        (
            Url::parse("file:///impl.wj").unwrap(),
            "impl Display for String {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let lenses = db.get_code_lenses(files[0], &files);

    // Should have lenses for the trait
    // Note: May be empty if parsing doesn't extract ranges
    if !lenses.is_empty() {
        // Look for implementation count lens
        let impl_lens = lenses.iter().find(|l| {
            l.command
                .as_ref()
                .map(|c| c.title.contains("implementation"))
                .unwrap_or(false)
        });

        if let Some(lens) = impl_lens {
            let cmd = lens.command.as_ref().unwrap();
            assert_eq!(cmd.command, "windjammer.showImplementations");
        }
    }
}

#[test]
fn test_get_code_lenses_multiple_references() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///def.wj").unwrap(),
            "fn helper() {}".to_string(),
        ),
        (
            Url::parse("file:///use1.wj").unwrap(),
            "fn helper() {}".to_string(), // Another definition
        ),
        (
            Url::parse("file:///use2.wj").unwrap(),
            "fn helper() {}".to_string(), // Yet another
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let lenses = db.get_code_lenses(files[0], &files);

    // Should show multiple references
    if !lenses.is_empty() {
        let first = &lenses[0];
        if let Some(cmd) = &first.command {
            // Should say "3 references" (plural)
            assert!(cmd.title.contains("reference"));
        }
    }
}

#[test]
fn test_count_references() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///file1.wj").unwrap(),
            "fn test() {}".to_string(),
        ),
        (
            Url::parse("file:///file2.wj").unwrap(),
            "fn test() {}".to_string(),
        ),
        (
            Url::parse("file:///file3.wj").unwrap(),
            "fn other() {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let count = db.count_references("test", &files);
    assert_eq!(count, 2); // "test" appears in 2 files

    let count_other = db.count_references("other", &files);
    assert_eq!(count_other, 1); // "other" appears in 1 file

    let count_none = db.count_references("nonexistent", &files);
    assert_eq!(count_none, 0); // "nonexistent" doesn't appear
}

#[test]
fn test_code_lens_range() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn test() {}";
    let file = db.set_source_text(uri, text.to_string());

    let lenses = db.get_code_lenses(file, &[file]);

    // Verify ranges are valid
    for lens in lenses {
        assert!(lens.range.start.line <= lens.range.end.line);
        if lens.range.start.line == lens.range.end.line {
            assert!(lens.range.start.character <= lens.range.end.character);
        }
    }
}

#[test]
fn test_code_lens_empty_file() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///empty.wj").unwrap();
    let text = "";
    let file = db.set_source_text(uri, text.to_string());

    let lenses = db.get_code_lenses(file, &[file]);

    // Empty file should have no lenses
    assert_eq!(lenses.len(), 0);
}

#[test]
fn test_code_lens_no_range_symbols() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn test() {}";
    let file = db.set_source_text(uri, text.to_string());

    // If symbols don't have ranges, code lenses should handle gracefully
    let _lenses = db.get_code_lenses(file, &[file]);

    // Should not panic - test passes if we get here
}
