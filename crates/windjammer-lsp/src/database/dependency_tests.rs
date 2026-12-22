use super::*;

#[test]
fn test_build_dependency_graph_empty() {
    let mut db = WindjammerDatabase::new();

    let uri = Url::parse("file:///empty.wj").unwrap();
    let text = "";
    let file = db.set_source_text(uri, text.to_string());

    let graph = db.build_dependency_graph(&[file]);
    assert_eq!(graph.files.len(), 1);
    assert_eq!(graph.dependencies.len(), 0);
}

#[test]
fn test_dependency_graph_no_cycles() {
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

    let graph = db.build_dependency_graph(&files);
    assert!(!graph.has_circular_dependencies());
}

#[test]
fn test_get_dependencies() {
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

    let graph = db.build_dependency_graph(&files);
    let main_uri = Url::parse("file:///main.wj").unwrap();
    let _deps = graph.get_dependencies(&main_uri);

    // Verify we can get dependencies (may be empty)
    // Test passes if no panic occurs
}

#[test]
fn test_calculate_coupling() {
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

    let metrics = db.calculate_coupling(&files);
    assert_eq!(metrics.len(), 2);

    for (uri, _afferent, _efferent) in metrics {
        assert!(uri.as_str().starts_with("file:///"));
        // assert!(afferent >= 0); // Always true for usize
        // assert!(efferent >= 0); // Always true for usize
    }
}

#[test]
fn test_dependency_kind() {
    assert_eq!(DependencyKind::Import, DependencyKind::Import);
    assert_ne!(DependencyKind::Import, DependencyKind::SymbolReference);
}

#[test]
fn test_file_dependency_structure() {
    let dep = FileDependency {
        from: Url::parse("file:///a.wj").unwrap(),
        to: Url::parse("file:///b.wj").unwrap(),
        kind: DependencyKind::Import,
    };

    assert_eq!(dep.from.as_str(), "file:///a.wj");
    assert_eq!(dep.to.as_str(), "file:///b.wj");
    assert_eq!(dep.kind, DependencyKind::Import);
}

#[test]
fn test_find_circular_dependencies() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = vec![
        (Url::parse("file:///a.wj").unwrap(), "fn a() {}".to_string()),
        (Url::parse("file:///b.wj").unwrap(), "fn b() {}".to_string()),
    ]
    .into_iter()
    .map(|(uri, text)| db.set_source_text(uri, text))
    .collect();

    let _cycles = db.find_circular_dependencies(&files);
    // Should not panic, may be empty
    // Test passes if no panic occurs
}
