//! One-file-per-entry registries (registry/README.md): every entry is well formed and named by its id, ids are unique,
//! the compiled tables hold exactly the entries, no `.gitignore` rule hides an entry, the retired shared lists stay
//! retired, and the legacy code tables only shrink. Each check is also planted in a scratch tree and must fail there
//! (`*_is_refused` tests).

#[allow(dead_code)]
#[path = "../build_support/fragments.rs"]
mod fragments;
#[allow(dead_code)]
#[path = "common/scratch.rs"]
mod scratch;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The changelog section directories (tools/docs_truth/changelog.rs `SECTIONS`).
const SECTIONS: &[&str] = &["added", "changed", "deprecated", "removed", "fixed", "security"];

/// Legacy code tables that take no new codes (every new code is a `registry/diagnostics/` entry) and only shrink.
const LEGACY_ERROR_CODES_MAX: usize = 33;
const LEGACY_ERROR_CATALOG_MAX: usize = 5;
const LEGACY_LINT_CODES_MAX: usize = 7;

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

/// One TOML table per file: the array `key` holds exactly one table; returns its `field` string.
fn one_table(f: &fragments::Fragment, key: &str, field: &str, problems: &mut Vec<String>) -> Option<String> {
    let v: toml::Value = match toml::from_str(&read(&f.path)) {
        Ok(v) => v,
        Err(e) => {
            problems.push(format!("{}: not TOML: {e}", f.name));
            return None;
        }
    };
    let tables = v.get(key).and_then(|t| t.as_array()).map_or(0, |a| a.len());
    let others: Vec<&String> = v.as_table().into_iter().flat_map(|t| t.keys()).filter(|k| *k != key).collect();
    if tables != 1 || !others.is_empty() {
        problems.push(format!("{}: an entry is exactly one `[[{key}]]` table (found {tables}, other keys {others:?})", f.name));
        return None;
    }
    let id = v[key][0].get(field).and_then(|s| s.as_str()).map(String::from);
    if id.is_none() {
        problems.push(format!("{}: the `[[{key}]]` has no `{field}`", f.name));
    }
    id
}

/// Every problem with the registries under `root` (empty: all well formed).
fn registry_problems(root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let mut take = |r: Result<Vec<fragments::Fragment>, Vec<String>>, problems: &mut Vec<String>| r.unwrap_or_else(|p| {
        problems.extend(p);
        Vec::new()
    });

    // diagnostics: `<CODE>.rs`, one `code: "<CODE>",` line
    for f in take(fragments::list(root, "registry/diagnostics", "rs"), &mut problems) {
        let well_formed = f.stem.strip_prefix("WJ").or_else(|| f.stem.strip_prefix('W')).is_some_and(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit()));
        let text = read(&f.path);
        let ids: Vec<&str> = text.lines().filter_map(|l| l.trim().strip_prefix("code: \"")).filter_map(|r| r.strip_suffix("\",")).collect();
        if !well_formed || ids != [f.stem.as_str()] || !text.starts_with("CodeInfo {") {
            problems.push(format!("{}: a `CodeInfo {{ .. }}` entry named `WJ`/`W` + four digits with exactly one `code: \"{}\",` line (found {ids:?})", f.name, f.stem));
        }
    }

    // promises: `<slug of id>.toml`, one `[[promise]]`
    let promises = take(fragments::list(root, "registry/promises", "toml"), &mut problems);
    let ids: Vec<(String, &fragments::Fragment)> = promises.iter().filter_map(|f| one_table(f, "promise", "id", &mut problems).map(|id| (id, f))).collect();
    problems.extend(fragments::check_ids(&ids, fragments::slug));

    // acceptance cases: `tests/promises/<group>/<slug of name>.toml`, one `[[case]]`, names unique across groups
    let mut cases: Vec<(String, fragments::Fragment)> = Vec::new();
    for g in take(fragments::groups(root, "tests/promises"), &mut problems) {
        for f in take(fragments::list(root, &g.name, "toml"), &mut problems) {
            if let Some(name) = one_table(&f, "case", "name", &mut problems) {
                cases.push((name, f));
            }
        }
    }
    let refs: Vec<(String, &fragments::Fragment)> = cases.iter().map(|(n, f)| (n.clone(), f)).collect();
    problems.extend(fragments::check_ids(&refs, fragments::slug));

    // changelog: `registry/changelog/<section>/<name>.md`, one `- ` bullet
    for g in take(fragments::groups(root, "registry/changelog"), &mut problems) {
        if !SECTIONS.contains(&g.stem.as_str()) {
            problems.push(format!("{}: not a changelog section ({})", g.name, SECTIONS.join(", ")));
        }
        for f in take(fragments::list(root, &g.name, "md"), &mut problems) {
            let text = read(&f.path);
            let bullets = text.lines().filter(|l| l.starts_with("- ")).count();
            if bullets != 1 || !text.starts_with("- ") || text.lines().any(|l| !l.is_empty() && !l.starts_with("- ") && !l.starts_with("  ")) {
                problems.push(format!("{}: an entry is one `- ` bullet (continuation lines indented two spaces)", f.name));
            }
        }
    }

    // std method names: empty files
    for f in take(fragments::list(root, "registry/std_methods", ""), &mut problems) {
        if std::fs::metadata(&f.path).map_or(true, |m| m.len() != 0) {
            problems.push(format!("{}: a std method entry is an empty file named by the method", f.name));
        }
    }
    problems
}

/// Every retired shared list that came back (empty: all stay retired).
fn retired_list_problems(root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    for f in ["src/diagnostics/codes_errors.rs", "src/diagnostics/codes_lints.rs"] {
        if root.join(f).exists() {
            problems.push(format!("{f}: retired; a diagnostic code is one file in registry/diagnostics/"));
        }
    }
    if read(&root.join("docs/promises.toml")).lines().any(|l| l.trim_start().starts_with("[[promise]]")) {
        problems.push("docs/promises.toml: holds only the `max_pending` ratchet; a promise is one file in registry/promises/".into());
    }
    for e in std::fs::read_dir(root.join("tests/promises")).into_iter().flatten().flatten() {
        if e.path().is_file() && e.path().extension().is_some_and(|x| x == "toml") {
            problems.push(format!("{}: retired; an acceptance case is one file in tests/promises/<group>/", fragments::repo_path(root, &e.path())));
        }
    }
    let changelog = read(&root.join("CHANGELOG.md"));
    let unreleased = changelog.split_once("\n## [Unreleased]").map(|(_, rest)| rest.split("\n## [").next().unwrap_or("")).unwrap_or("");
    if unreleased.lines().any(|l| l.starts_with("- ") || l.starts_with("### ")) {
        problems.push("CHANGELOG.md: `## [Unreleased]` takes no entries; an entry is one file in registry/changelog/<section>/".into());
    }
    if read(&root.join("src/stdlib_surface/known_methods.rs")).lines().any(|l| {
        let t = l.trim();
        t.starts_with('"') && t.ends_with("\",")
    }) {
        problems.push("src/stdlib_surface/known_methods.rs: holds no method list; a std method name is one file in registry/std_methods/".into());
    }
    problems
}

#[test]
fn every_registry_entry_is_well_formed_and_named_by_its_id() {
    let problems = registry_problems(&root());
    assert!(problems.is_empty(), "registry problems (registry/README.md):\n  {}", problems.join("\n  "));
}

#[test]
fn the_retired_shared_lists_stay_retired() {
    let problems = retired_list_problems(&root());
    assert!(problems.is_empty(), "edits to retired shared lists (registry/README.md; scripts/wj/registry_split.wj moves them):\n  {}", problems.join("\n  "));
}

/// Registry entries under `root` that a `.gitignore` rule covers (tracked or not). `git add` skips such a file without
/// a word, so the entry is there for its author and missing from every other checkout.
fn ignored_entries(root: &Path) -> Vec<String> {
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").current_dir(root).args(args).output().expect("run git");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    for state in ["--others", "--cached"] {
        out.extend(git(&["ls-files", state, "--ignored", "--exclude-standard", "--", "registry", "tests/promises"]));
    }
    out.retain(|f| !f.ends_with(".DS_Store"));
    out
}

#[test]
fn no_registry_entry_is_ignored_by_git() {
    if !root().join(".git").exists() {
        return; // a source archive, not a checkout
    }
    let ignored = ignored_entries(&root());
    assert!(ignored.is_empty(), "registry entries a .gitignore rule hides from `git add` (un-ignore the directory in .gitignore):\n  {}", ignored.join("\n  "));
}

#[test]
fn the_compiled_tables_hold_exactly_the_entries() {
    let codes: Vec<String> = fragments::list(&root(), "registry/diagnostics", "rs").unwrap().into_iter().map(|f| f.stem).collect();
    let compiled: Vec<String> = windjammer::diagnostics::codes::all().map(|c| c.code.to_string()).collect();
    assert_eq!(compiled, codes, "diagnostics::codes::CODES is registry/diagnostics/ in file-name order");
    let methods: Vec<String> = fragments::list(&root(), "registry/std_methods", "").unwrap().into_iter().map(|f| f.stem).collect();
    assert_eq!(windjammer::stdlib_surface::known_methods::KNOWN_METHODS, methods.as_slice(), "KNOWN_METHODS is registry/std_methods/ in byte order");
}

#[test]
fn the_legacy_code_tables_only_shrink() {
    let counts = [
        ("src/error_codes.rs", windjammer::error_codes::get_registry().all_codes().len(), LEGACY_ERROR_CODES_MAX),
        ("src/error_catalog.rs", windjammer::error_catalog::ErrorCatalog::new().errors.len(), LEGACY_ERROR_CATALOG_MAX),
        ("src/linter/codes.rs", windjammer::linter::codes::LINT_CODES.len(), LEGACY_LINT_CODES_MAX),
    ];
    for (file, n, max) in counts {
        assert!(n <= max, "{file}: {n} codes, more than {max}: a new code is one file in registry/diagnostics/ (registry/README.md)");
        assert!(n == max, "{file}: {n} codes; lower its maximum in tests/registry_fragments_test.rs to {n}");
    }
}

// ---- must-fail plants: each check refuses its planted fault ----

fn plant(tag: &str, files: &[(&str, &str)]) -> scratch::Scratch {
    let s = scratch::Scratch::new(tag);
    for (p, text) in files {
        let path = s.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    s
}

fn assert_refused(problems: Vec<String>, expect: &[&str]) {
    for e in expect {
        assert!(problems.iter().any(|p| p.contains(e)), "expected a problem naming {e:?}, got:\n  {}", problems.join("\n  "));
    }
}

const PROMISE_A: &str = "[[promise]]\nid = \"wj frob\"\nstatement = \"s\"\n";
const CASE_A: &str = "[[case]]\nname = \"frob works\"\npolarity = \"positive\"\n";
const CODE_A: &str = "CodeInfo {\n    code: \"WJ0001\",\n}\n";

#[test]
fn a_clean_planted_tree_passes() {
    let s = plant(
        "reg-clean",
        &[
            ("registry/diagnostics/WJ0001.rs", CODE_A),
            ("registry/promises/wj-frob.toml", PROMISE_A),
            ("tests/promises/frob/frob-works.toml", CASE_A),
            ("tests/promises/frob/README.md", "notes\n"),
            ("registry/changelog/fixed/001-frob.md", "- frob\n  more\n"),
            ("registry/std_methods/frob", ""),
            ("docs/promises.toml", "max_pending = 0\n"),
            ("CHANGELOG.md", "# Changelog\n\n## [Unreleased]\n\npointer\n\n## [0.1.0]\n\n### Added\n- old\n"),
        ],
    );
    let mut problems = registry_problems(s.path());
    problems.extend(retired_list_problems(s.path()));
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_duplicate_or_misnamed_id_is_refused() {
    let s = plant(
        "reg-dup",
        &[
            ("registry/promises/wj-frob.toml", PROMISE_A),
            ("registry/promises/wj-frob-again.toml", PROMISE_A),
            ("tests/promises/a/frob-works.toml", CASE_A),
            ("tests/promises/b/frob-works.toml", CASE_A),
            ("registry/promises/two.toml", "[[promise]]\nid = \"two\"\n[[promise]]\nid = \"two\"\n"),
            ("registry/diagnostics/WJ0002.rs", CODE_A),
            ("registry/changelog/stray.md", "- s\n"),
        ],
    );
    assert_refused(registry_problems(s.path()), &["wj-frob-again.toml", "duplicate id", "b/frob-works.toml", "two.toml", "WJ0002.rs", "stray.md"]);
}

#[test]
fn a_malformed_entry_is_refused() {
    let s = plant(
        "reg-bad",
        &[
            ("registry/promises/bad name.toml", PROMISE_A),
            ("registry/promises/con.toml", "[[promise]]\nid = \"con\"\n"),
            ("registry/promises/nested/x.toml", PROMISE_A),
            ("registry/changelog/misc/001-x.md", "- x\n"),
            ("registry/changelog/fixed/002-y.md", "- y\n- z\n"),
            ("registry/std_methods/len", "x"),
            ("registry/diagnostics/WJ0003.txt", CODE_A),
        ],
    );
    assert_refused(
        registry_problems(s.path()),
        &["bad name.toml", "con.toml", "nested", "misc", "002-y.md", "std_methods/len", "WJ0003.txt"],
    );
}

#[test]
fn names_differing_only_in_case_are_refused() {
    let s = plant("reg-case", &[("registry/std_methods/len", "")]);
    std::fs::write(s.join("registry/std_methods/LEN"), "").unwrap();
    let names: Vec<_> = std::fs::read_dir(s.join("registry/std_methods")).unwrap().flatten().collect();
    if names.len() < 2 {
        return; // a case-insensitive file system cannot hold both: the collision is a merge conflict there instead
    }
    assert_refused(registry_problems(s.path()), &["case"]);
}

#[test]
fn an_edit_to_a_retired_list_is_refused() {
    let s = plant(
        "reg-retired",
        &[
            ("src/diagnostics/codes_errors.rs", "pub static ERRORS: &[CodeInfo] = &[];\n"),
            ("src/diagnostics/codes_lints.rs", "pub static LINTS: &[CodeInfo] = &[];\n"),
            ("docs/promises.toml", "max_pending = 0\n\n[[promise]]\nid = \"wj frob\"\n"),
            ("tests/promises/run.toml", CASE_A),
            ("CHANGELOG.md", "# Changelog\n\n## [Unreleased]\n\n### Fixed\n- frob\n\n## [0.1.0]\n"),
            ("src/stdlib_surface/known_methods.rs", "pub const KNOWN_METHODS: &[&str] = &[\n    \"frob\",\n];\n"),
        ],
    );
    assert_refused(
        retired_list_problems(s.path()),
        &["codes_errors.rs", "codes_lints.rs", "docs/promises.toml", "tests/promises/run.toml", "CHANGELOG.md", "known_methods.rs"],
    );
}

#[test]
fn an_entry_hidden_by_gitignore_is_refused() {
    let s = plant("reg-ignored", &[(".gitignore", "**/build/\n"), ("tests/promises/build/frob-works.toml", CASE_A), ("tests/promises/run/frob-runs.toml", CASE_A)]);
    let git = |args: &[&str]| assert!(std::process::Command::new("git").current_dir(s.path()).args(args).status().unwrap().success(), "git {args:?}");
    let hidden = ["tests/promises/build/frob-works.toml"];
    git(&["init", "-q"]);
    assert_eq!(ignored_entries(s.path()), hidden, "not committed");
    git(&["add", "-f", "."]);
    assert_eq!(ignored_entries(s.path()), hidden, "committed with `git add -f`");
    std::fs::write(s.join(".gitignore"), "**/build/\n!/tests/promises/build/\n").unwrap();
    assert!(ignored_entries(s.path()).is_empty());
}

/// Problems name a file relative to the repository root with forward slashes, whichever way the OS spells the path
/// (Windows canonicalizes to `\\?\C:\...`).
#[test]
fn a_windows_path_is_reported_relative_with_forward_slashes() {
    let want = "tests/promises/b/frob-works.toml";
    for (root, path) in [
        (r"\\?\C:\Temp\wj-reg-1", r"\\?\C:\Temp\wj-reg-1\tests\promises\b\frob-works.toml"),
        (r"C:\Temp\wj-reg-1", r"\\?\C:\Temp\wj-reg-1\tests\promises\b\frob-works.toml"),
        (r"\\?\C:\Temp\wj-reg-1", r"C:\Temp\wj-reg-1\tests/promises\b\frob-works.toml"),
        (r"\\?\UNC\host\share\wj", r"\\host\share\wj\tests\promises\b\frob-works.toml"),
        ("/tmp/wj-reg-1/", "/tmp/wj-reg-1/tests/promises/b/frob-works.toml"),
    ] {
        assert_eq!(fragments::repo_path(Path::new(root), Path::new(path)), want, "{root} | {path}");
    }
    let outside = fragments::repo_path(Path::new(r"C:\Temp\wj"), Path::new(r"C:\Temp\wj-other\x.toml"));
    assert_eq!(outside, "C:/Temp/wj-other/x.toml");
}

/// The slug rule the file names follow (registry/README.md), pinned so a change to it is deliberate.
#[test]
fn the_slug_rule_is_stable() {
    let cases: BTreeMap<&str, &str> = [("wj run --error-format", "wj-run-error-format"), ("code WJ0003", "code-wj0003"), ("  A__b  ", "a-b")].into_iter().collect();
    for (id, want) in cases {
        assert_eq!(fragments::slug(id), want);
    }
    assert!(fragments::slug(&"word ".repeat(40)).len() <= fragments::SLUG_MAX);
}
