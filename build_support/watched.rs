//! Every path build.rs watches (`cargo:rerun-if-changed`), in one table that build.rs and the gates both read.
//!
//! Cargo checks a watched directory recursively by mtime, so a file written anywhere under a watched path reruns
//! build.rs, and a rerun that changes a generated table recompiles the whole library. build.rs emits no watch of
//! its own: every watched path is listed here (or in [`super::content_key::INPUTS`], which the content key also
//! hashes), plus the discovered test module files. The gates in tests/build_rerun_stability_test.rs and
//! tests/docs_truth_test.rs read this table and fail when a gitignored path, or a path a generator or writer
//! produces, lies under a watched path.

/// Sources of the `wj docs` index compiled into the binary: `(static name, directory, extension)`. Only the files
/// of the directory with that extension are embedded, but the whole directory is watched.
pub const DOCS_SOURCES: &[(&str, &str, &str)] = &[
    ("DOCS_AGENT", "docs/agent", "md"),
    ("VERIFIED_EXAMPLES", "examples/verified", "wj"),
];

/// The hand-written builtins list of the docs index.
pub const DOCS_BUILTINS: &str = "agent_index/builtins.txt";

/// Trees compiled into the binary by `embedded_assets`: `(static name, directory, roots under it)`. An empty root
/// is the whole directory.
pub const EMBEDDED_ASSETS: &[(&str, &str, &[&str])] = &[
    ("STDLIB_META", "stdlib_meta", &[""]),
    ("STD_WJ", "std", &[""]),
    (
        "RUNTIME_CRATE",
        "crates/windjammer-runtime",
        &["Cargo.toml", "src", "shared/Cargo.toml", "shared/src"],
    ),
];

/// The build script itself and the shared test helper every generated test module includes.
pub const BUILD_SCRIPT: &[&str] = &["build.rs", "build_support", "tests/common/test_utils.rs"];

/// Every fixed path in this table, relative to the manifest directory (the content-key inputs are separate).
pub fn paths() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    out.extend(DOCS_SOURCES.iter().map(|(_, dir, _)| *dir));
    out.push(DOCS_BUILTINS);
    out.extend(EMBEDDED_ASSETS.iter().map(|(_, dir, _)| *dir));
    out.extend(BUILD_SCRIPT.iter().copied());
    out
}

/// Whether `path` (relative, `/`-separated) is a watched path or lies under one in `watched`.
pub fn under_watched<'a>(path: &str, watched: &[&'a str]) -> Option<&'a str> {
    let path = path.trim_start_matches("./").trim_end_matches('/');
    watched
        .iter()
        .copied()
        .find(|w| path == *w || path.starts_with(&format!("{w}/")))
}
