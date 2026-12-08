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
