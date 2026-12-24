//! Git dependency cache layout: bare repo (no hooks, no `.git` path component) plus a plain-file source export.
//! Runs through the real graph + lock path with a local file:// repository (no network).

#[path = "common/plain_paths.rs"]
mod plain_paths;
use plain_paths::file_url;
use std::path::{Path, PathBuf};
use std::process::Command;
use windjammer::package::graph::{cache_ignore_warning, cache_key, resolve};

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

/// `p` with `/` on every OS: a backslash in a manifest's TOML string would be an escape.
fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn have_git() -> bool {
    Command::new("git").arg("--version").output().is_ok()
}

fn setup(r: &Path) -> String {
    write(r, "lib/src/lib.wj", "pub fn v() -> int { 1 }\n");
    git(&r.join("lib"), &["init", "-q"]);
    git(&r.join("lib"), &["add", "."]);
    git(&r.join("lib"), &["commit", "-qm", "one"]);
    let url = file_url(&r.join("lib"));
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
    let url = file_url(&r.join("lib"));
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
    let other = file_url(&r.join("other"));
    let evil = format!("--output={}/PWNED", slash(r));
    assert_refused_without_escape(r, &format!("evil = {{ git = \"{other}\", rev = \"{evil}\" }}"), "starts with `-`");
}

#[test]
fn git_dep_transitive_url_cannot_inject_a_git_option() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let evil = format!("--upload-pack=touch {}/PWNED", slash(r));
    assert_refused_without_escape(r, &format!("evil = {{ git = \"{evil}\" }}"), "starts with `-`");
}

#[test]
fn git_dep_transitive_branch_cannot_inject_a_git_option() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let other = file_url(&r.join("other"));
    assert_refused_without_escape(r, &format!("evil = {{ git = \"{other}\", branch = \"--output={}/PWNED\" }}", slash(r)), "starts with `-`");
}

#[test]
fn git_dep_transitive_rev_cannot_escape_the_cache_by_path() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let other = file_url(&r.join("other"));
    assert_refused_without_escape(r, &format!("evil = {{ git = \"{other}\", rev = \"-/../../../a\" }}"), "starts with `-`");
    // a path-like rev from the top-level manifest is not a commit id either
    let d2 = tempfile::tempdir().unwrap();
    let r2 = d2.path();
    let url = setup(r2);
    write(r2, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\", rev = \"HEAD/../../../a\" }}\n"));
    let err = resolve(&r2.join("app")).expect_err("a path-like rev must be refused");
    assert!(err.contains("not a commit id"), "{err}");
    assert!(!r2.join("a").exists());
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
    let evil = format!("--output={}/PWNED", slash(r));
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
    assert_eq!(std::fs::read_to_string(bare.join("info/attributes")).unwrap(), "* -export-subst -export-ignore -text -ident -filter !working-tree-encoding\n");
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

// ---- review round 2: lock bypass, key sanitizing, transports, symlinks ----

#[test]
fn git_dep_short_rev_never_builds_a_branch_named_like_it() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let url = setup(r);
    let a = git(&r.join("lib"), &["rev-parse", "HEAD"]);
    let short = a[..8].to_string();
    write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\", rev = \"{short}\" }}\n"));
    // locked at A while no such branch exists
    let n = resolve(&r.join("app")).unwrap();
    assert_eq!(n[0].rev.as_deref(), Some(a.as_str()));
    let lock = std::fs::read_to_string(r.join("app/wj.lock")).unwrap();
    // upstream now has commit B and a branch named after A's short sha pointing at B
    write(r, "lib/src/lib.wj", "pub fn v() -> int { 2 }\n");
    git(&r.join("lib"), &["commit", "-qam", "two"]);
    let b = git(&r.join("lib"), &["rev-parse", "HEAD"]);
    git(&r.join("lib"), &["branch", &short, &b]);
    // a fresh machine (or a refreshed cache) clones every branch: simulate it with an empty cache
    std::fs::remove_dir_all(r.join("app/.wj-cache")).unwrap();
    let n2 = resolve(&r.join("app")).expect("the lock pins A: the branch must not matter");
    assert_eq!(n2[0].rev.as_deref(), Some(a.as_str()), "built the wrong commit");
    assert!(std::fs::read_to_string(n2[0].lib_entry().unwrap()).unwrap().contains("{ 1 }"));
    assert_eq!(lock, std::fs::read_to_string(r.join("app/wj.lock")).unwrap(), "the lock must not be rewritten");
    // without a lock the ambiguity is a named error, never B
    std::fs::remove_file(r.join("app/wj.lock")).unwrap();
    std::fs::remove_dir_all(r.join("app/.wj-cache")).unwrap();
    match resolve(&r.join("app")) {
        Err(e) => panic!("objects only: the branch must not matter, got {e}"),
        Ok(n) => assert_eq!(n[0].rev.as_deref(), Some(a.as_str()), "built B"),
    }
}

#[test]
fn git_dep_tag_like_rev_says_to_use_branch_or_full_sha() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let url = setup(r);
    write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\", rev = \"v1.0\" }}\n"));
    let err = resolve(&r.join("app")).expect_err("a tag name is not a rev");
    assert!(err.contains("not a commit id") && err.contains("branch") && err.contains("full commit sha"), "{err}");
}

#[test]
fn git_dep_transitive_local_url_is_refused_but_top_level_is_allowed() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    app_with_transitive(r, &format!("evil = {{ git = \"{}\" }}", file_url(&r.join("other"))));
    let err = resolve(&r.join("app")).expect_err("a transitive file:// url must be refused");
    assert!(err.contains("only allowed in the top-level"), "{err}");
    let d2 = tempfile::tempdir().unwrap();
    let r2 = d2.path();
    app_with_transitive(r2, &format!("evil = {{ git = \"{}\" }}", slash(&r2.join("other"))));
    let err = resolve(&r2.join("app")).expect_err("a transitive local path must be refused");
    assert!(err.contains("only allowed in the top-level"), "{err}");
}

#[test]
fn git_dep_exotic_transports_are_blocked_even_at_top_level() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nx = {{ git = \"ext::touch {}/PWNED\" }}\n", slash(r)));
    assert!(resolve(&r.join("app")).is_err());
    assert!(!r.join("PWNED").exists());
}

#[cfg(unix)]
fn symlink_lib(r: &Path, target: &str) -> Result<(), String> {
    setup(r);
    std::os::unix::fs::symlink(target, r.join("lib/link")).unwrap();
    git(&r.join("lib"), &["add", "-A"]);
    git(&r.join("lib"), &["commit", "-qm", "link"]);
    resolve(&r.join("app")).map(|_| ())
}

#[cfg(unix)]
#[test]
fn git_dep_symlink_leaving_the_tree_is_refused() {
    if !have_git() {
        return;
    }
    for target in ["/etc/passwd", "../../outside", "src/../../up"] {
        let d = tempfile::tempdir().unwrap();
        let err = symlink_lib(d.path(), target).expect_err(target);
        assert!(err.contains("symlink") && err.contains("leaves the source tree"), "{target}: {err}");
    }
    let d = tempfile::tempdir().unwrap();
    symlink_lib(d.path(), "src/lib.wj").expect("a symlink that stays inside the tree is fine");
}

#[test]
fn cache_key_is_always_one_normal_path_component() {
    for url in [
        "https://h/x\\..\\..\\x",
        "https://h/C:evil",
        "C:evil",
        "https://h/a\\b.git",
        "git@h:..\\..\\x",
        "https://h/ünï code",
        "/",
        "",
    ] {
        let k = windjammer::package::graph::cache_key(url).unwrap_or_else(|e| panic!("{url}: {e}"));
        let p = std::path::Path::new(&k);
        let comps: Vec<_> = p.components().collect();
        assert!(comps.len() == 1 && matches!(comps[0], std::path::Component::Normal(_)), "{url} -> {k}");
        assert!(k.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')), "{url} -> {k}");
        assert!(k != "." && k != "..", "{url} -> {k}");
    }
    assert!(windjammer::package::graph::cache_key("https://h/..").is_err());
    assert!(windjammer::package::graph::cache_key("https://h/.").is_err());
}

#[test]
fn remote_url_classification() {
    assert!(windjammer::package::graph::is_remote_url("https://h/r") && windjammer::package::graph::is_remote_url("ssh://h/r") && windjammer::package::graph::is_remote_url("git://h/r") && windjammer::package::graph::is_remote_url("git@h:o/r.git"));
    assert!(!windjammer::package::graph::is_remote_url("file:///x") && !windjammer::package::graph::is_remote_url("/x") && !windjammer::package::graph::is_remote_url("../x") && !windjammer::package::graph::is_remote_url("ext::sh") && !windjammer::package::graph::is_remote_url("C:\\x") && !windjammer::package::graph::is_remote_url("http://h/r"));
}


#[cfg(unix)]
#[test]
fn git_dep_symlink_chains_cannot_leave_the_tree() {
    if !have_git() {
        return;
    }
    for links in [&[("a", "."), ("d", "a/a/../..")][..], &[("a", "."), ("e", "a/a/a/../../../x")][..]] {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        setup(r);
        for (n, t) in links {
            std::os::unix::fs::symlink(t, r.join("lib").join(n)).unwrap();
        }
        git(&r.join("lib"), &["add", "-A"]);
        git(&r.join("lib"), &["commit", "-qm", "chain"]);
        let err = resolve(&r.join("app")).expect_err("a link chain that resolves outside the tree must be refused");
        assert!(err.contains("symlink") && err.contains("source tree"), "{links:?}: {err}");
    }
}

#[test]
fn git_dep_cache_reuse_checks_the_origin_url() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    setup(r);
    let n = resolve(&r.join("app")).unwrap();
    let bare = n[0].git_dir.clone().unwrap();
    git(&bare, &["config", "remote.origin.url", "file:///somewhere/else"]);
    let err = resolve(&r.join("app")).expect_err("a bare repo of another origin must not be reused");
    assert!(err.contains("belongs to"), "{err}");
}

#[cfg(unix)]
#[test]
fn git_dep_cached_export_is_rechecked_for_escaping_links() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    setup(r);
    let n = resolve(&r.join("app")).unwrap();
    let src = r.join("app/.wj-cache/git-src");
    let export = std::fs::read_dir(&src).unwrap().flatten().map(|e| e.path()).find(|p| p.is_dir()).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", export.join("planted")).unwrap();
    let err = resolve(&r.join("app")).expect_err("a link planted in a cached export must be refused");
    assert!(err.contains("symlink") && err.contains("source tree"), "{err}");
}

#[test]
fn git_dep_tag_object_sha_says_it_names_a_tag() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let url = setup(r);
    git(&r.join("lib"), &["-c", "user.name=t", "-c", "user.email=t@t", "tag", "-a", "-m", "rel", "v1"]);
    let tag = git(&r.join("lib"), &["rev-parse", "v1"]);
    write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\", rev = \"{tag}\" }}\n"));
    let err = resolve(&r.join("app")).expect_err("a tag object is not a commit");
    assert!(err.contains("names a tag, not a commit"), "{err}");
}

#[test]
fn git_dep_clone_checks_received_objects() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let url = setup(r);
    // a tree with two entries of the same name: git's own fsck calls it an error, so a checked transfer refuses it
    let lib = r.join("lib");
    let blob = git(&lib, &["hash-object", "-w", "src/lib.wj"]);
    let raw: Vec<u8> = {
        let mut v = Vec::new();
        for _ in 0..2 {
            v.extend_from_slice(b"100644 dup\0");
            v.extend((0..20).map(|i| u8::from_str_radix(&blob[i * 2..i * 2 + 2], 16).unwrap()));
        }
        v
    };
    let f = r.join("badtree");
    std::fs::write(&f, raw).unwrap();
    let tree = git(&lib, &["hash-object", "-t", "tree", "--literally", "-w", f.to_str().unwrap()]);
    let commit = git(&lib, &["-c", "user.name=t", "-c", "user.email=t@t", "commit-tree", &tree, "-m", "bad"]);
    git(&lib, &["update-ref", "refs/heads/master", &commit]);
    git(&lib, &["update-ref", "refs/heads/main", &commit]);
    let _ = url;
    let err = resolve(&r.join("app")).expect_err("a repository with a corrupt tree must be refused at clone");
    assert!(err.contains("fsck") || err.contains("duplicate") || err.contains("failed"), "{err}");
}

/// The export has the committed bytes whatever line-end settings git runs with. They are set in the cached repository, so
/// the test does not depend on the machine's own git config.
#[test]
fn git_dep_export_keeps_line_ends_whatever_the_git_config() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "lib/.gitattributes", "auto.txt text=auto\n");
    write(r, "lib/auto.txt", "a\nb\n");
    write(r, "lib/plain.txt", "a\nb\n");
    setup(r);
    let n = resolve(&r.join("app")).unwrap();
    let bare = n[0].git_dir.clone().unwrap();
    for (autocrlf, eol) in [("true", "native"), ("false", "crlf")] {
        git(&bare, &["config", "core.autocrlf", autocrlf]);
        git(&bare, &["config", "core.eol", eol]);
        std::fs::remove_dir_all(r.join("app/.wj-cache/git-src")).unwrap();
        let n = resolve(&r.join("app")).unwrap();
        let root = n[0].root.clone().unwrap();
        for f in ["auto.txt", "plain.txt"] {
            let got = std::fs::read_to_string(root.join(f)).unwrap();
            assert_eq!(got, "a\nb\n", "{f}: autocrlf={autocrlf} eol={eol}");
        }
    }
}

/// The dependency's own `.gitattributes` cannot convert the exported files: the export is what the lock names.
#[test]
fn git_dep_export_applies_no_content_conversion() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "lib/.gitattributes", "eol.txt text eol=crlf\nid.txt ident\nfilter.txt filter=up\nenc.txt working-tree-encoding=UTF-16LE\n");
    write(r, "lib/eol.txt", "a\nb\n");
    write(r, "lib/id.txt", "$Id$\n");
    write(r, "lib/filter.txt", "a\nb\n");
    write(r, "lib/enc.txt", "a\0\n\0b\0\n\0"); // UTF-16LE; committed as "a\nb\n"
    setup(r);
    let n = resolve(&r.join("app")).unwrap();
    // a filter driver the user has configured; its output is git's version line
    git(n[0].git_dir.as_ref().unwrap(), &["config", "filter.up.smudge", "git version"]);
    std::fs::remove_dir_all(r.join("app/.wj-cache/git-src")).unwrap();
    let n = resolve(&r.join("app")).unwrap();
    let root = n[0].root.clone().unwrap();
    for (f, want) in [("eol.txt", "a\nb\n"), ("id.txt", "$Id$\n"), ("filter.txt", "a\nb\n"), ("enc.txt", "a\nb\n")] {
        assert_eq!(std::fs::read_to_string(root.join(f)).unwrap(), want, "{f}");
    }
}

/// An export made before the line ends were pinned (`<key>-<shortrev>`, no format suffix) is not reused.
#[test]
fn git_dep_export_of_an_older_format_is_not_reused() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let url = setup(r);
    let n = resolve(&r.join("app")).unwrap();
    let rev = n[0].rev.clone().unwrap();
    let old = r.join("app/.wj-cache/git-src").join(format!("{}-{}", cache_key(&url).unwrap(), &rev[..12]));
    std::fs::remove_dir_all(r.join("app/.wj-cache/git-src")).unwrap();
    write(&old, "src/lib.wj", "pub fn v() -> int { 1 }\r\n");
    let n = resolve(&r.join("app")).unwrap();
    let got = std::fs::read_to_string(n[0].root.as_ref().unwrap().join("src/lib.wj")).unwrap();
    assert_eq!(got, "pub fn v() -> int { 1 }\n");
}
