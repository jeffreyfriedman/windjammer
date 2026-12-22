//! A build script rerun must be cheap: no test output file, and no `git status`, may cost a library recompile.
//!
//! Measured (cargo -v): "Dirty windjammer: the file `tests` has changed". A build-script rerun recompiles the
//! whole library (~4-8 min), and build.rs reran whenever anything under a watched path changed: the test
//! suite writes files under `tests/` (tests/generated, per-project .wj-cache dirs), and `git status` rewrites
//! `.git/index`, which build.rs also watched. Gates here pin the fixes: git queries never rewrite the index,
//! generated files are written only on change, build.rs does not watch the index or all of `tests/`, and a
//! test file the build has not seen yet is reported loudly.

#[path = "../build_support/content_key.rs"]
#[allow(dead_code)] // only INPUTS is read here
mod content_key;
#[path = "../build_support/stable_build.rs"]
mod stable_build;
#[path = "../build_support/test_modules.rs"]
mod test_modules;
#[path = "../build_support/watched.rs"]
mod watched;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

/// A `git` invocation in `dir` that never takes optional locks (does not rewrite `.git/index`).
/// Use `diff-index -p HEAD` rather than `git diff HEAD`, which rewrites a stale index even with that flag.
fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("--no-optional-locks").args(args).current_dir(dir);
    cmd
}

fn mtime(p: &Path) -> SystemTime {
    std::fs::metadata(p).unwrap().modified().unwrap()
}

/// Backdate a file so an mtime change is visible regardless of filesystem timestamp resolution.
fn backdate(p: &Path) {
    let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
}

#[test]
fn unchanged_generated_content_keeps_the_file_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("generated.rs");
    assert!(stable_build::write_if_changed(&p, "pub const A: u8 = 1;\n").unwrap(), "first write creates the file");
    backdate(&p);
    let before = mtime(&p);
    assert!(!stable_build::write_if_changed(&p, "pub const A: u8 = 1;\n").unwrap());
    assert_eq!(mtime(&p), before, "identical content must not bump the mtime (it would recompile the library)");
    assert!(stable_build::write_if_changed(&p, "pub const A: u8 = 2;\n").unwrap(), "changed content is written");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "pub const A: u8 = 2;\n");
}

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    out
}

/// A repo whose index is stale (a tracked file has a newer stat than the index recorded), which is the
/// state in which a plain `git status` refreshes and rewrites `.git/index`.
fn repo_with_stale_index() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    // Same content, new mtime: status must re-hash it and (optionally) refresh the index entry.
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    let index = root.join(".git/index");
    backdate(&index);
    (dir, index)
}

#[test]
fn build_script_git_queries_do_not_rewrite_the_index() {
    let (dir, index) = repo_with_stale_index();
    let before = mtime(&index);
    for args in [&["status", "--porcelain", "--untracked-files=no"][..], &["diff-index", "-p", "HEAD"][..]] {
        let out = git_command(dir.path(), args).output().unwrap();
        assert!(out.status.success());
    }
    assert_eq!(mtime(&index), before, "the build script's git calls rewrote .git/index, which makes every build dirty");
}

/// Mutation witness: the same query without `--no-optional-locks` does rewrite the index, so the gate above
/// can fail (if this ever stops holding, git changed and the gate needs a new witness).
#[test]
fn plain_git_status_does_rewrite_a_stale_index() {
    let (dir, index) = repo_with_stale_index();
    let before = mtime(&index);
    git(dir.path(), &["status", "--porcelain", "--untracked-files=no"]);
    assert_ne!(mtime(&index), before, "plain `git status` no longer refreshes the index; update the witness");
}

/// `git diff HEAD` is not a safe substitute: it rewrites a stale index even under `--no-optional-locks`.
#[test]
fn plain_git_diff_head_rewrites_a_stale_index_even_without_optional_locks() {
    let (dir, index) = repo_with_stale_index();
    let before = mtime(&index);
    git_command(dir.path(), &["diff", "HEAD"]).output().unwrap();
    assert_ne!(mtime(&index), before, "`git diff HEAD` no longer rewrites the index; build.rs could use it again");
}

#[test]
fn build_rs_uses_the_stable_helpers_and_does_not_watch_the_index() {
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs")).unwrap();
    assert!(!src.contains("\"index\""), "build.rs must not rerun on .git/index (git status rewrites it)");
    assert!(!src.contains("\"diff\", \"HEAD\""), "`git diff HEAD` rewrites a stale index; use diff-index -p HEAD");
    assert!(!src.contains("Command::new(\"git\")"), "build.rs must not run git directly; it does not query git at all");
    for line in src.lines().filter(|l| l.contains("fs::write(")) {
        assert!(line.contains("stamp"), "build.rs writes `{}` unconditionally; use stable_build::write_if_changed", line.trim());
    }
}

/// Every path build.rs watches: the table in build_support/watched.rs and the content-key inputs (the discovered test
/// module files are watched one by one and are tracked by construction).
fn all_watched() -> Vec<&'static str> {
    let mut w = watched::paths();
    w.extend(content_key::INPUTS.iter().copied());
    w
}

/// Every watch comes from the table: build.rs names no watched path of its own, so the gates below see all of them,
/// directory watches included.
#[test]
fn build_rs_watches_only_the_table() {
    let src =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs")).unwrap();
    assert_eq!(
        watched_literals(&src),
        Vec::<String>::new(),
        "build.rs watches a path outside build_support/watched.rs"
    );
    assert!(
        src.contains("watched::paths()"),
        "build.rs emits the watched table"
    );
    // red: a literal watch in build.rs is reported
    assert_eq!(
        watched_literals("println!(\"cargo:rerun-if-changed=examples/verified\");"),
        vec!["examples/verified"]
    );
}

/// Cargo treats a rerun-if-changed path that does not exist as always stale, so a watched path missing from a fresh clone
/// reruns build.rs on every build (for example `agent_index/docs_index.json`, gitignored build output). Every watched
/// path must be tracked in git.
#[test]
fn build_rs_watches_only_paths_a_fresh_clone_has() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let watched = all_watched();
    for w in [
        "build_support",
        "agent_index/builtins.txt",
        "examples/verified",
        "docs/agent",
        "std",
    ] {
        assert!(watched.contains(&w), "the table names `{w}`: {watched:?}");
    }
    let tracked = tracked_files(root);
    for w in &watched {
        let present = tracked
            .iter()
            .any(|t| t == w || t.starts_with(&format!("{w}/")));
        assert!(present, "build.rs watches `{w}`, which a fresh clone does not have: every build would rerun build.rs");
    }
    // red: a watched build output is reported
    assert!(
        !tracked.iter().any(|t| t == "agent_index/docs_index.json"),
        "the planted path is untracked, so the loop above would fail on it"
    );
}

fn tracked_files(root: &Path) -> Vec<String> {
    let out = git_command(root, &["ls-files", "-z", "--", "."])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect()
}

/// Cargo checks a watched directory recursively by mtime, so a file written under a watched path reruns build.rs and can
/// recompile the library on the next build (`wj agent-index` once wrote `examples/verified/manifest.json` on every
/// promise-gate run). Gitignored paths are where writers put output, so no `.gitignore` in the repo may ignore a path
/// under a watched one, and no `.gitignore` may sit inside one. Patterns that match at any depth (`target/`,
/// `*.tmp-gen`, `**/build/`) name tool output in general, not a path, and are not checked here; the writers' own
/// outputs are checked by `agent_index_writes_only_under_its_output` and docs_truth's `published_files_are_not_watched`.
#[test]
fn nothing_gitignored_lives_under_a_watched_path() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let watched = all_watched();
    let mut problems = Vec::new();
    for gi in tracked_files(root)
        .iter()
        .filter(|t| t.ends_with(".gitignore"))
    {
        let dir = gi.strip_suffix(".gitignore").unwrap().trim_end_matches('/');
        let text = std::fs::read_to_string(root.join(gi)).unwrap();
        problems.extend(
            ignored_under_watched(dir, &text, &watched)
                .into_iter()
                .map(|p| format!("{gi}: {p}")),
        );
    }
    assert_eq!(
        problems,
        Vec::<String>::new(),
        "gitignored output under a path build.rs watches recompiles the library on the next build"
    );
    // red: the entry that made every promise-gate run recompile the library is reported, and so is a nested .gitignore
    assert_eq!(
        ignored_under_watched(
            "",
            "# x\n/examples/verified/manifest.json\n*.tmp-gen\n",
            &watched
        ),
        vec!["`/examples/verified/manifest.json` is under watched `examples/verified`"]
    );
    assert_eq!(
        ignored_under_watched("", "std/**/*.rs\n!std/**/lib.rs\n", &watched),
        vec!["`std/**/*.rs` is under watched `std`"]
    );
    assert_eq!(
        ignored_under_watched("docs/agent", "*.json\n", &watched).len(),
        1,
        "a .gitignore inside a watched directory"
    );
}

/// The anchored patterns of a `.gitignore` in `dir` (relative to the root, `""` for the root) that ignore a path at or
/// under a watched path, or ignore a watched path's parent.
fn ignored_under_watched(dir: &str, text: &str, watched: &[&str]) -> Vec<String> {
    if let Some(w) = watched::under_watched(dir, watched).filter(|_| !dir.is_empty()) {
        return vec![format!("the .gitignore in `{dir}` is under watched `{w}`")];
    }
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let body = line.trim_end_matches('/');
        // git anchors a pattern that has a slash before its end; others match at any depth.
        if !body.contains('/') || body.starts_with("**/") {
            continue;
        }
        let rel = body.trim_start_matches('/');
        let full = if dir.is_empty() {
            rel.to_string()
        } else {
            format!("{dir}/{rel}")
        };
        let literal = full
            .split(['*', '?', '['])
            .next()
            .unwrap_or_default()
            .trim_end_matches('/');
        let hit = watched::under_watched(literal, watched).or_else(|| {
            watched
                .iter()
                .copied()
                .find(|w| !literal.is_empty() && w.starts_with(&format!("{literal}/")))
        });
        if let Some(w) = hit {
            out.push(format!("`{line}` is under watched `{w}`"));
        }
    }
    out
}

/// `wj agent-index -o DIR` writes only under DIR: the promise gate runs it on every merge-gate run, and a write under a
/// watched path (it once wrote `examples/verified/manifest.json` into the build checkout) reran build.rs and recompiled
/// the library on the next build. The verified manifest and the docs index come from the sources in the binary.
#[test]
fn agent_index_writes_only_under_its_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let watched = all_watched();
    let before = snapshot(root, &watched);
    let out = tempfile::tempdir().unwrap();
    windjammer::agent_index::generate_agent_index(out.path()).unwrap();
    let after = snapshot(root, &watched);
    let changed: Vec<&String> = after
        .iter()
        .filter(|e| !before.contains(e))
        .map(|(p, _, _)| p)
        .collect();
    let removed: Vec<&String> = before
        .iter()
        .filter(|e| !after.contains(e))
        .map(|(p, _, _)| p)
        .collect();
    assert!(
        changed.is_empty() && removed.is_empty(),
        "wj agent-index wrote under a watched path: {changed:?} {removed:?}"
    );
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(out.path().join("verified_manifest.json")).unwrap(),
    )
    .unwrap();
    let examples = std::fs::read_dir(root.join("examples/verified"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "wj"))
        .count();
    assert_eq!(
        manifest["count"], examples,
        "the manifest lists the examples built into the binary"
    );
    let docs: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.path().join("docs_index.json")).unwrap())
            .unwrap();
    assert!(
        docs.as_array().is_some_and(|a| a.len() > 100),
        "the docs index is built from the embedded sources"
    );
}

/// `(path, length, mtime)` of every file at or under the watched paths.
fn snapshot(root: &Path, watched: &[&str]) -> Vec<(String, u64, SystemTime)> {
    fn walk(p: &Path, root: &Path, out: &mut Vec<(String, u64, SystemTime)>) {
        let Ok(meta) = std::fs::metadata(p) else {
            return;
        };
        if meta.is_dir() {
            for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
                walk(&e.path(), root, out);
            }
        } else {
            let rel = p
                .strip_prefix(root)
                .unwrap_or(p)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, meta.len(), meta.modified().unwrap()));
        }
    }
    let mut out = Vec::new();
    for w in watched {
        walk(&root.join(w), root, &mut out);
    }
    out.sort();
    out
}

/// The literal paths in `cargo:rerun-if-changed=PATH` lines (paths built from variables are skipped).
fn watched_literals(src: &str) -> Vec<String> {
    src.lines()
        .filter_map(|l| {
            l.split_once("cargo:rerun-if-changed=")
                .map(|(_, rest)| rest)
        })
        .map(|rest| rest.split('"').next().unwrap_or_default().to_string())
        .filter(|p| !p.is_empty() && !p.contains('{'))
        .collect()
}

/// build.rs no longer watches `tests/` as a whole (test output files made every build dirty), so a test
/// file added after the last build-script run is not in the `all` binary yet. This is the loud signal.
#[test]
fn every_test_file_is_part_of_the_generated_all_binary() {
    const GENERATED: &str = include_str!(concat!(env!("OUT_DIR"), "/all_tests_generated.rs"));
    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let missing: Vec<String> = test_modules::discover_test_modules(&tests_dir)
        .unwrap()
        .into_iter()
        .filter(|m| !GENERATED.contains(&format!("/tests/{}\"", m.rel_path)))
        .map(|m| format!("tests/{}", m.rel_path))
        .collect();
    assert!(
        missing.is_empty(),
        "{missing:?} not in the `all` test binary yet. cargo only rescans tests/ when build.rs or a known test \
         file changes (watching the whole directory made every test run dirty the next build). Run `touch build.rs` once."
    );
}
