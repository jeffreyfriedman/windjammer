//! Git dependency cache layout: bare repo (no hooks, no `.git` path component) plus a plain-file source export.
//! Runs through the real graph + lock path with a local file:// repository (no network).

use std::path::{Path, PathBuf};
use std::process::Command;
use windjammer::package::graph::{cache_ignore_warning, resolve};

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git").current_dir(dir).args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn write(root: &Path, rel: &str, s: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

fn all_paths(d: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(d).unwrap().flatten() {
        out.push(e.path());
        if e.path().is_dir() {
            all_paths(&e.path(), out);
        }
    }
}

fn have_git() -> bool {
    Command::new("git").arg("--version").output().is_ok()
}

fn setup(r: &Path) -> String {
    write(r, "lib/src/lib.wj", "pub fn v() -> int { 1 }\n");
    git(&r.join("lib"), &["init", "-q"]);
    git(&r.join("lib"), &["add", "."]);
    git(&r.join("lib"), &["commit", "-qm", "one"]);
    let url = format!("file://{}", r.join("lib").display());
    write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\" }}\n"));
    url
}

#[test]
fn git_dep_cache_has_no_dot_git_component_and_no_hooks() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    setup(r);
    let n = resolve(&r.join("app")).unwrap();
    let mut ps = Vec::new();
    all_paths(&r.join("app/.wj-cache"), &mut ps);
    assert!(!ps.is_empty());
    assert!(ps.iter().all(|p| p.components().all(|c| c.as_os_str() != ".git")), "a `.git` path component exists: {ps:?}");
    for h in ps.iter().filter(|p| p.file_name().is_some_and(|f| f == "hooks")) {
        assert!(std::fs::read_dir(h).unwrap().next().is_none(), "hooks dir not empty: {}", h.display());
    }
    let root = n[0].source_root().unwrap();
    assert!(root.starts_with(r.join("app/.wj-cache")), "{}", root.display());
    assert!(n[0].lib_entry().unwrap().is_file());
}

#[test]
fn git_dep_resolve_twice_is_idempotent() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    setup(r);
    let n1 = resolve(&r.join("app")).unwrap();
    let lock1 = std::fs::read_to_string(r.join("app/wj.lock")).unwrap();
    let n2 = resolve(&r.join("app")).unwrap();
    assert_eq!(n1[0].source_root(), n2[0].source_root());
    assert_eq!(lock1, std::fs::read_to_string(r.join("app/wj.lock")).unwrap());
    assert!(lock1.contains("git-tree:"), "{lock1}");
    assert!(lock1.contains(&git(&r.join("lib"), &["rev-parse", "HEAD^{tree}"])), "lock must record the tree hash: {lock1}");
}

#[test]
fn git_dep_lock_detects_a_rewritten_tree() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    setup(r);
    resolve(&r.join("app")).unwrap();
    let lock = std::fs::read_to_string(r.join("app/wj.lock")).unwrap();
    let forged = lock.lines().map(|l| if l.trim_start().starts_with("hash = ") { "hash = \"git-tree:0000000000000000000000000000000000000000\"".to_string() } else { l.to_string() }).collect::<Vec<_>>().join("\n");
    std::fs::write(r.join("app/wj.lock"), format!("{forged}\n")).unwrap();
    let drift = windjammer::package::lock::diff(&r.join("app")).unwrap();
    assert!(drift.errors.iter().any(|e| e.contains("history was rewritten")), "a wrong tree hash must be reported: {:?}", drift.errors);
}

#[test]
fn git_dep_cache_ignore_warning_only_when_not_ignored() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "plain/x", "");
    assert!(cache_ignore_warning(&r.join("plain")).is_none(), "outside a work tree there is nothing to warn about");
    let p = r.join("proj");
    std::fs::create_dir_all(p.join(".wj-cache")).unwrap();
    git(&p, &["init", "-q"]);
    let w = cache_ignore_warning(&p).expect("a work tree that does not ignore the cache must warn");
    assert!(w.contains(".wj-cache/"), "{w}");
    std::fs::write(p.join(".gitignore"), ".wj-cache/\n").unwrap();
    assert!(cache_ignore_warning(&p).is_none());
}

// ---- untrusted manifests: option and path injection ----

/// Snapshot of every file path under `d` except below `skip` (a `.wj-cache` directory).
fn snapshot_outside(d: &Path, skip: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    all_paths(d, &mut v);
    v.retain(|p| !p.starts_with(skip));
    v.sort();
    v
}

/// A project `app` depending on `lib` (a git repo whose own wj.toml carries `lib_deps`).
fn app_with_transitive(r: &Path, lib_deps: &str) {
    write(r, "lib/wj.toml", &format!("[package]\nname = \"lib\"\n\n[dependencies]\n{lib_deps}\n"));
    write(r, "lib/src/lib.wj", "pub fn v() -> int { 1 }\n");
    write(r, "other/src/lib.wj", "pub fn o() -> int { 1 }\n");
    git(&r.join("other"), &["init", "-q"]);
    git(&r.join("other"), &["add", "."]);
    git(&r.join("other"), &["commit", "-qm", "one"]);
    git(&r.join("lib"), &["init", "-q"]);
    git(&r.join("lib"), &["add", "."]);
    git(&r.join("lib"), &["commit", "-qm", "one"]);
    let url = format!("file://{}", r.join("lib").display());
    write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\" }}\n"));
}

fn assert_refused_without_escape(r: &Path, lib_deps: &str, expect: &str) {
    app_with_transitive(r, lib_deps);
    let before = snapshot_outside(r, &r.join("app/.wj-cache"));
    let err = resolve(&r.join("app")).expect_err("a malicious transitive manifest must be refused");
    assert!(err.contains(expect), "wrong error: {err}");
    let after = snapshot_outside(r, &r.join("app/.wj-cache"));
    let created: Vec<_> = after.iter().filter(|p| !before.contains(p)).collect();
    assert!(created.iter().all(|p| p.file_name().is_some_and(|f| f == "wj.lock")), "files created outside .wj-cache: {created:?}");
    assert!(!r.join("PWNED").exists() && !r.join("a").exists());
}

#[test]
fn git_dep_transitive_rev_cannot_inject_a_git_option() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let other = format!("file://{}", r.join("other").display());
    let evil = format!("--output={}/PWNED", r.display());
    assert_refused_without_escape(r, &format!("evil = {{ git = \"{other}\", rev = \"{evil}\" }}"), "starts with `-`");
}

#[test]
fn git_dep_transitive_url_cannot_inject_a_git_option() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let evil = format!("--upload-pack=touch {}/PWNED", r.display());
    assert_refused_without_escape(r, &format!("evil = {{ git = \"{evil}\" }}"), "starts with `-`");
}

#[test]
fn git_dep_transitive_branch_cannot_inject_a_git_option() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let other = format!("file://{}", r.join("other").display());
    assert_refused_without_escape(r, &format!("evil = {{ git = \"{other}\", branch = \"--output={}/PWNED\" }}", r.display()), "starts with `-`");
}

#[test]
fn git_dep_transitive_rev_cannot_escape_the_cache_by_path() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let other = format!("file://{}", r.join("other").display());
    assert_refused_without_escape(r, &format!("evil = {{ git = \"{other}\", rev = \"-/../../../a\" }}"), "starts with `-`");
    let d2 = tempfile::tempdir().unwrap();
    let r2 = d2.path();
    let other2 = format!("file://{}", r2.join("other").display());
    assert_refused_without_escape(r2, &format!("evil = {{ git = \"{other2}\", rev = \"HEAD/../../../a\" }}"), "not found");
}

#[test]
fn git_dep_lock_file_rev_cannot_inject_a_git_option() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    setup(r);
    resolve(&r.join("app")).unwrap();
    let lock = std::fs::read_to_string(r.join("app/wj.lock")).unwrap();
    let evil = format!("--output={}/PWNED", r.display());
    let forged: String = lock.lines().map(|l| if l.trim_start().starts_with("rev = ") { format!("rev = \"{evil}\"") } else { l.to_string() }).collect::<Vec<_>>().join("\n");
    std::fs::write(r.join("app/wj.lock"), format!("{forged}\n")).unwrap();
    let err = resolve(&r.join("app")).expect_err("a forged lock rev must be refused");
    assert!(err.contains("starts with `-`"), "{err}");
    assert!(!r.join("PWNED").exists());
}

// ---- correctness of what gets locked ----

#[test]
fn git_dep_short_rev_is_locked_as_the_full_sha() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let url = setup(r);
    let full = git(&r.join("lib"), &["rev-parse", "HEAD"]);
    write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\", rev = \"{}\" }}\n", &full[..8]));
    let n = resolve(&r.join("app")).unwrap();
    assert_eq!(n[0].rev.as_deref(), Some(full.as_str()));
    let lock = std::fs::read_to_string(r.join("app/wj.lock")).unwrap();
    assert!(lock.contains(&full), "{lock}");
    // the short spelling in wj.toml still agrees with the full sha in the lock on the next run
    resolve(&r.join("app")).unwrap();
}

#[test]
fn git_dep_missing_branch_is_an_error_not_head() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let url = setup(r);
    write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\", branch = \"no-such-branch\" }}\n"));
    let err = resolve(&r.join("app")).expect_err("a missing branch must not fall back to HEAD");
    assert!(err.contains("branch `no-such-branch` was not found"), "{err}");
}

#[test]
fn git_dep_export_ignores_attributes_so_the_tree_matches_the_lock() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "lib/.gitattributes", "skipped.txt export-ignore\nstamp.txt export-subst\n");
    write(r, "lib/skipped.txt", "kept\n");
    write(r, "lib/stamp.txt", "$Format:%H$\n");
    let url = setup(r);
    let n = resolve(&r.join("app")).unwrap();
    let root = n[0].root.clone().unwrap();
    assert_eq!(std::fs::read_to_string(root.join("skipped.txt")).unwrap(), "kept\n");
    assert_eq!(std::fs::read_to_string(root.join("stamp.txt")).unwrap(), "$Format:%H$\n");
    let bare = n[0].git_dir.clone().unwrap();
    assert_eq!(std::fs::read_to_string(bare.join("info/attributes")).unwrap(), "* -export-subst -export-ignore\n");
    let _ = url;
}

// ---- concurrency ----

#[test]
fn git_dep_concurrent_resolves_share_one_complete_bare_repo() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    setup(r);
    // enough objects that a clone takes a visible while
    for i in 0..300 {
        write(r, &format!("lib/data/f{i}.txt"), &format!("{i}\n").repeat(200));
    }
    git(&r.join("lib"), &["add", "-A"]);
    git(&r.join("lib"), &["commit", "-qm", "many"]);
    let app = r.join("app");
    let results: Vec<_> = (0..6)
        .map(|_| {
            let app = app.clone();
            std::thread::spawn(move || resolve(&app).map(|n| (n[0].rev.clone(), n[0].lib_entry().map(|p| p.is_file()))))
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect();
    for res in &results {
        let (rev, entry) = res.as_ref().unwrap_or_else(|e| panic!("a concurrent resolve failed: {e}"));
        assert_eq!(rev, &results[0].as_ref().unwrap().0);
        assert_eq!(*entry, Some(true));
    }
    let mut ps = Vec::new();
    all_paths(&app.join(".wj-cache"), &mut ps);
    assert!(ps.iter().all(|p| !p.to_string_lossy().contains(".tmp-")), "temp leftovers: {ps:?}");
}
