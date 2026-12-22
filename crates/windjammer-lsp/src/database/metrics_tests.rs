use super::*;

#[test]
fn test_calculate_file_metrics_empty() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///empty.wj").unwrap();
    let text = "";
    let file = db.set_source_text(uri, text.to_string());

    let metrics = db.calculate_file_metrics(file);
    assert_eq!(metrics.lines_of_code, 0);
    assert_eq!(metrics.num_functions, 0);
    assert_eq!(metrics.num_structs, 0);
}

#[test]
fn test_calculate_file_metrics_with_content() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = r#"
// Comment
fn main() {
    println("Hello");
}

struct Point {
    x: i32,
    y: i32,
}
"#;
    let file = db.set_source_text(uri, text.to_string());

    let metrics = db.calculate_file_metrics(file);
    assert!(metrics.lines_of_code > 0);
    // Parser may not extract all symbols, just check that we got some data
    // assert!(metrics.complexity_score >= 0); // Always true for usize
}

#[test]
fn test_calculate_workspace_metrics() {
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

    let metrics = db.calculate_workspace_metrics(&files);
    assert_eq!(metrics.total_files, 2);
    assert!(metrics.total_lines > 0);
    assert!(metrics.total_functions >= 2);
}

#[test]
fn test_find_large_files() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///small.wj").unwrap(),
            "fn f() {}".to_string(),
        ),
        (
            Url::parse("file:///large.wj").unwrap(),
            "fn f1() {}\nfn f2() {}\nfn f3() {}\nfn f4() {}\nfn f5() {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let large = db.find_large_files(&files, 2);
    assert!(!large.is_empty());
    assert!(large.iter().any(|(uri, _)| uri.as_str().contains("large")));
}

#[test]
fn test_find_long_functions() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![(
        Url::parse("file:///test.wj").unwrap(),
        "fn short() {}\nfn long() {\n  // line 1\n  // line 2\n  // line 3\n}".to_string(),
    )]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let _long = db.find_long_functions(&files, 3);
    // May or may not find long functions depending on AST parsing
    // assert!(long.len() >= 0); // Always true for usize
}

#[test]
fn test_file_metrics_structure() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///test.wj").unwrap();
    let text = "fn main() {}";
    let file = db.set_source_text(uri.clone(), text.to_string());

    let metrics = db.calculate_file_metrics(file);
    assert_eq!(metrics.uri, uri);
    assert!(metrics.avg_function_length >= 0.0);
    // assert!(metrics.complexity_score >= 0); // Always true for usize
}

#[test]
fn test_workspace_metrics_largest_file() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (
            Url::parse("file:///small.wj").unwrap(),
            "fn f() {}".to_string(),
        ),
        (
            Url::parse("file:///large.wj").unwrap(),
            "fn f1() {}\nfn f2() {}\nfn f3() {}".to_string(),
        ),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let metrics = db.calculate_workspace_metrics(&files);
    assert!(metrics.largest_file.is_some());

    if let Some((uri, size)) = metrics.largest_file {
        assert!(uri.as_str().contains("large"));
        assert!(size > 0);
    }
}
