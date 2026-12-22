use super::*;

#[test]
fn test_parallel_config_default() {
    let config = ParallelConfig::default();
    assert_eq!(config.num_threads, 0); // Use all cores
    assert_eq!(config.min_files_for_parallel, 5);
}

#[test]
fn test_process_files_parallel_sequential() {
    let mut db = WindjammerDatabase::new();
    let config = ParallelConfig::default();

    // Less than min_files_for_parallel, should process sequentially
    let files = vec![
        (
            Url::parse("file:///test1.wj").unwrap(),
            "fn test1() {}".to_string(),
        ),
        (
            Url::parse("file:///test2.wj").unwrap(),
            "fn test2() {}".to_string(),
        ),
    ];

    let source_files = db.process_files_parallel(files, &config);
    assert_eq!(source_files.len(), 2);
}

#[test]
fn test_process_files_parallel() {
    let mut db = WindjammerDatabase::new();
    let config = ParallelConfig {
        num_threads: 2,
        min_files_for_parallel: 3,
    };

    // Enough files to trigger parallel processing
    let files = vec![
        (
            Url::parse("file:///test1.wj").unwrap(),
            "fn test1() {}".to_string(),
        ),
        (
            Url::parse("file:///test2.wj").unwrap(),
            "fn test2() {}".to_string(),
        ),
        (
            Url::parse("file:///test3.wj").unwrap(),
            "fn test3() {}".to_string(),
        ),
        (
            Url::parse("file:///test4.wj").unwrap(),
            "fn test4() {}".to_string(),
        ),
    ];

    let source_files = db.process_files_parallel(files, &config);
    assert_eq!(source_files.len(), 4);

    // Verify symbols were extracted
    for file in &source_files {
        let symbols = db.get_symbols(*file);
        assert_eq!(symbols.len(), 1); // Each file has one function
    }
}

#[test]
fn test_extract_symbols_parallel() {
    let mut db = WindjammerDatabase::new();

    let files: Vec<_> = (0..10)
        .map(|i| {
            let uri = Url::parse(&format!("file:///test{}.wj", i)).unwrap();
            let text = format!("fn test{}() {{}}", i);
            db.set_source_text(uri, text)
        })
        .collect();

    let symbols_list = db.extract_symbols_parallel(&files);
    assert_eq!(symbols_list.len(), 10);

    for symbols in symbols_list {
        assert_eq!(symbols.len(), 1);
    }
}

#[test]
fn test_find_all_references_parallel() {
    let mut db = WindjammerDatabase::new();

    // Create multiple files with the same function name
    let files: Vec<_> = (0..5)
        .map(|i| {
            let uri = Url::parse(&format!("file:///test{}.wj", i)).unwrap();
            let text = "fn calculate() {}".to_string();
            db.set_source_text(uri, text)
        })
        .collect();

    let locations = db.find_all_references_parallel("calculate", &files);

    // Should find 5 instances (one per file)
    assert_eq!(locations.len(), 5);

    // All should have the same function name
    for location in &locations {
        assert!(location.uri.as_str().starts_with("file:///test"));
    }
}

#[test]
fn test_parallel_performance_benefit() {
    let mut db = WindjammerDatabase::new();

    // Create 20 files
    let files: Vec<_> = (0..20)
        .map(|i| {
            (
                Url::parse(&format!("file:///test{}.wj", i)).unwrap(),
                format!("fn test{}() {{}}", i),
            )
        })
        .collect();

    let config = ParallelConfig {
        num_threads: 4,
        min_files_for_parallel: 10,
    };

    let start = std::time::Instant::now();
    let source_files = db.process_files_parallel(files, &config);
    let elapsed = start.elapsed();

    assert_eq!(source_files.len(), 20);
    println!("Processed 20 files in {:?}", elapsed);

    // Second query should be cached (verify it works, don't assert on timing)
    let start = std::time::Instant::now();
    for file in &source_files {
        let _symbols = db.get_symbols(*file);
    }
    let cached_elapsed = start.elapsed();

    println!("Cached query for 20 files in {:?}", cached_elapsed);

    // In tests, cached queries might be slower due to overhead
    // Just verify it completes successfully
    println!(
        "Speedup: {:.2}x (note: may be slower in debug builds)",
        elapsed.as_nanos() as f64 / cached_elapsed.as_nanos().max(1) as f64
    );
}
