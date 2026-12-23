//! Dependency graph of a `wj.toml` project: path and git dependencies (ADR-0010 option A), pinned by `wj.lock`.
//!
//! One graph for both execution paths: the interpreter loads Windjammer dependencies as source from
//! [`DepNode::source_root`]; the compiled build points Cargo at the same directories. Git dependencies are
//! cloned once into a cache keyed by URL and checked out at the commit recorded in `wj.lock` (written on
//! first resolution, so later runs and machines get the same code).

use super::lock::{self, LockEntry, Policy};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub use super::lock::LOCKFILE;

/// What a dependency is, decided from its files (not its name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepKind {
    /// Has `wj.toml` or `.wj` sources: loaded as Windjammer source.
    Windjammer,
    /// A Rust crate (Cargo.toml, or a version-only registry dependency).
    Rust,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepNode {
    /// Name as written in `wj.toml` (`-` kept); the importable crate name is [`DepNode::crate_name`].
    pub name: String,
    pub kind: DepKind,
    /// Package directory (None for registry-only Rust crates).
    pub root: Option<PathBuf>,
    /// Pinned git commit, when the dependency comes from git.
    pub rev: Option<String>,
    pub source: String,
    /// Bare repository holding a git dependency's history (its files live in `root`, which has no `.git`).
    pub git_dir: Option<PathBuf>,
}

impl DepNode {
    pub fn crate_name(&self) -> String {
        self.name.replace('-', "_")
    }

    /// Directory whose files form the library's module tree (`src/` when present).
    pub fn source_root(&self) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let src = root.join("src");
        Some(if src.is_dir() { src } else { root.clone() })
    }

    /// Library entry (`lib.wj` / `mod.wj` at the source root), if any.
    pub fn lib_entry(&self) -> Option<PathBuf> {
        let s = self.source_root()?;
        ["lib.wj", "mod.wj"].iter().map(|f| s.join(f)).find(|p| p.is_file())
    }
}

/// Cache directory for git checkouts: `<project>/.wj-cache/git` (the project-local cache that is already
/// gitignored). Project-scoped, so resolution never reads the environment or the user's home directory.
pub fn git_cache_dir(project_root: &Path) -> PathBuf {
    project_root.join(".wj-cache").join("git")
}

pub(crate) fn git(args: &[&str], dir: Option<&Path>) -> Result<String, String> {
    let mut c = Command::new("git");
    if let Some(d) = dir {
        c.current_dir(d);
    }
    let o = c.args(args).output().map_err(|e| format!("cannot run git: {e}"))?;
    if !o.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Runs git with `input` on stdin (used for `cat-file --batch-check`).
fn git_stdin(args: &[&str], input: &str) -> Result<String, String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut c = Command::new("git").args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("cannot run git: {e}"))?;
    let mut si = c.stdin.take().ok_or("no stdin")?;
    let data = input.to_string();
    let w = std::thread::spawn(move || si.write_all(data.as_bytes()));
    let o = c.wait_with_output().map_err(|e| e.to_string())?;
    let _ = w.join();
    if !o.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// `<stem>-<hash>`: a single normal path component for any url. The stem keeps only `[A-Za-z0-9._-]` (everything
/// else, including `\` and `:`, becomes `_`), so no separator, `..` or drive prefix can reach `cache.join(key)`.
#[doc(hidden)]
pub fn cache_key(url: &str) -> Result<String, String> {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in url.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    let raw = url.trim_end_matches(".git").rsplit('/').next().unwrap_or("repo");
    let stem: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    if stem == "." || stem == ".." {
        return Err(format!("git dependency url `{}` is refused: its last path segment is `{stem}`", url.escape_debug()));
    }
    Ok(format!("{}-{:016x}", if stem.is_empty() { "repo" } else { &stem }, h))
}

/// Remote transports a dependency may use from any manifest: https, ssh (url or `user@host:path`) and git.
#[doc(hidden)]
pub fn is_remote_url(url: &str) -> bool {
    if ["https://", "ssh://", "git://"].iter().any(|p| url.starts_with(p)) {
        return true;
    }
    !url.contains("://") && url.find(':').is_some_and(|c| url[..c].contains('@') && !url[..c].contains('/'))
}

/// `-c` flags that make clone and fetch check every received object (`transfer.fsckObjects`) and limit git to the transports above; file:// and local paths only when `allow_local`.
fn protocol_flags(allow_local: bool) -> Vec<&'static str> {
    let mut v = vec!["-c", "transfer.fsckObjects=true", "-c", "protocol.allow=never", "-c", "protocol.https.allow=always", "-c", "protocol.ssh.allow=always", "-c", "protocol.git.allow=always"];
    if allow_local {
        v.extend(["-c", "protocol.file.allow=always"]);
    }
    v
}

/// A `rev` is a commit id (hex, at least 4 digits): a name such as `v1.0` is a ref, which git resolves before an
/// abbreviated id, so it could name a different commit than the one the author meant.
fn require_commit_id(r: &str) -> Result<(), String> {
    if r.len() >= 4 && r.len() <= 64 && r.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(format!("git dependency rev `{r}` is not a commit id: a rev is a commit hash (hex, at least 4 digits); use `branch = \"...\"` to follow a branch, or the full commit sha"))
    }
}

/// Manifests (including those of transitive dependencies) and lock files are untrusted: a value that starts with
/// `-` would reach git as an option, and control characters have no place in a url, branch or revision.
fn refuse_option_like(what: &str, v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(format!("git dependency {what} is empty"));
    }
    if v.starts_with('-') {
        return Err(format!("git dependency {what} `{v}` is refused: it starts with `-` and would be read by git as an option"));
    }
    if v.chars().any(|c| c.is_control()) {
        return Err(format!("git dependency {what} `{}` is refused: it contains control characters", v.escape_debug()));
    }
    Ok(())
}

/// `<pid>-<thread>-<nanos>`: no global state. Two threads differ by thread id, two calls on one thread by the
/// clock, and two processes by pid.
fn unique_suffix() -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::thread::current().id().hash(&mut h);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}-{:x}-{nanos}", std::process::id(), h.finish())
}

/// A full object name: 40 hex digits (SHA-1) or 64 (SHA-256).
fn is_full_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Pin the export so the exported tree is byte-identical to the locked tree on every machine: no `$Format$`
/// expansion and no ignored paths, whatever the repository's own `.gitattributes` says.
fn write_export_attributes(bare: &Path) -> Result<(), String> {
    let want = "* -export-subst -export-ignore\n";
    let f = bare.join("info").join("attributes");
    if std::fs::read_to_string(&f).is_ok_and(|c| c == want) {
        return Ok(());
    }
    std::fs::create_dir_all(bare.join("info")).map_err(|e| e.to_string())?;
    let t = bare.join("info").join(format!("attributes.tmp-{}", unique_suffix()));
    std::fs::write(&t, want).map_err(|e| e.to_string())?;
    std::fs::rename(&t, &f).map_err(|e| e.to_string())
}

/// Fetch `url` into a bare repository in the cache and materialize the tree of `rev` (or the `branch`/default HEAD
/// when unlocked) as plain files; returns (source dir, commit, bare git dir).
///
/// The Mac sandbox refuses writes to any directory named `.git` below the project, and to git's template hook
/// samples. So the cache holds a bare repo (`<key>.git`, cloned with an empty template: no hooks) and the source
/// tree is exported with `git archive` into `.wj-cache/git-src/<key>-<shortrev>/`, which contains no `.git` at all.
fn checkout(root: &Path, url: &str, branch: Option<&str>, rev: Option<&str>, allow_local: bool) -> Result<(PathBuf, String, PathBuf), String> {
    refuse_option_like("url", url)?;
    if let Some(b) = branch {
        refuse_option_like("branch", b)?;
    }
    if let Some(r) = rev {
        refuse_option_like("rev", r)?;
        require_commit_id(r)?;
    }
    if !allow_local && !is_remote_url(url) {
        return Err(format!("git dependency url `{url}` is refused: file:// urls and local paths are only allowed in the top-level project's wj.toml, not in a dependency's wj.toml or wj.lock (use https, ssh or git)"));
    }
    let cache = git_cache_dir(root);
    let key = cache_key(url)?;
    let bare = cache.join(format!("{key}.git"));
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let bare_s = bare.to_string_lossy().to_string();
    if !bare.join("HEAD").is_file() {
        // The warning is printed when a cache is first populated, not on every reuse.
        if let Some(w) = cache_ignore_warning(root) {
            crate::neprintln!("{w}");
        }
        // Clone into a private temp directory, then rename into place: git writes HEAD before the objects exist,
        // so a concurrent process must never see a half-made repository under the final name.
        let tmp = cache.join(format!("{key}.git.tmp-{}", unique_suffix()));
        let tmp_s = tmp.to_string_lossy().to_string();
        let _ = std::fs::remove_dir_all(&tmp);
        if let Err(e) = git(&[protocol_flags(allow_local).as_slice(), &["clone", "--quiet", "--bare", "--template=", "--", url, &tmp_s]].concat(), None) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        if let Err(e) = write_export_attributes(&tmp) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        if std::fs::rename(&tmp, &bare).is_err() {
            // a concurrent run finished first: use its repository, drop ours
            let _ = std::fs::remove_dir_all(&tmp);
            if !bare.join("HEAD").is_file() {
                return Err(format!("cannot create {}", bare.display()));
            }
        }
    }
    write_export_attributes(&bare)?;
    // The key is a 64-bit hash: never share or poison another dependency's bare repository.
    let origin = git(&["--git-dir", &bare_s, "config", "--get", "remote.origin.url"], None).unwrap_or_default();
    let same_local = || match (std::fs::canonicalize(&origin), std::fs::canonicalize(url)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if origin != url && !same_local() {
        return Err(format!("the cached repository {} belongs to `{origin}`, not `{url}` (cache key collision or edited cache); remove it from .wj-cache/git to re-clone", bare.display()));
    }
    let gd = |args: &[&str]| -> Result<String, String> {
        let mut v = vec!["--git-dir", bare_s.as_str()];
        v.extend(protocol_flags(allow_local));
        v.extend_from_slice(args);
        git(&v, None)
    };
    let commit_of = |r: &str| gd(&["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{r}^{{commit}}")]);
    // Objects only: `--disambiguate` lists object names that start with the rev and never looks at refs, so a branch
    // or tag named like the rev cannot win. Exactly one commit must match.
    let commit_by_id = |r: &str| -> Result<String, String> {
        let r = r.to_ascii_lowercase();
        let listed = gd(&["rev-parse", &format!("--disambiguate={r}")]).unwrap_or_default();
        let mut kinds = Vec::new();
        if !listed.is_empty() {
            let out = git_stdin(&["--git-dir", &bare_s, "cat-file", "--batch-check=%(objectname) %(objecttype)"], &format!("{listed}\n"))?;
            kinds = out.lines().filter_map(|l| l.split_once(' ')).map(|(o, t)| (o.to_string(), t.to_string())).collect();
        }
        let commits: Vec<&str> = kinds.iter().filter(|(_, t)| t == "commit").map(|(o, _)| o.as_str()).collect();
        match commits.as_slice() {
            [one] => Ok(one.to_string()),
            [] if kinds.iter().any(|(_, t)| t == "tag") => Err(format!("rev `{r}` names a tag, not a commit; use the commit sha it points to")),
            [] => Err(format!("revision `{r}` was not found in {url}")),
            _ => Err(format!("revision `{r}` is ambiguous: it starts more than one commit; use more digits")),
        }
    };
    let have = |r: &str| commit_by_id(r).is_ok();
    let refresh = || gd(&["fetch", "--quiet", "origin", "+refs/heads/*:refs/heads/*"]);
    let full = match rev {
        Some(r) => {
            if !have(r) {
                refresh()?;
            }
            commit_by_id(r)?
        }
        None => {
            refresh().ok();
            match branch {
                Some(b) => commit_of(&format!("refs/heads/{b}")).map_err(|_| format!("branch `{b}` was not found in {url}"))?,
                None => commit_of("HEAD")?,
            }
        }
    };
    if !is_full_sha(&full) {
        return Err(format!("git returned `{full}` for the revision, which is not a full commit hash"));
    }
    if let Some(r) = rev {
        if !full.starts_with(&r.to_ascii_lowercase()) {
            return Err(format!("rev `{r}` resolved to commit {full}, which does not start with it (a branch or tag is named `{r}`?); use the full commit sha"));
        }
    }
    let src_root = root.join(".wj-cache").join("git-src");
    let dest = src_root.join(format!("{key}-{}", &full[..12]));
    if dest.is_dir() {
        // a cached export is not trusted: someone may have planted a link in it since it was checked
        refuse_escaping_symlinks(&dest)?;
    } else {
        std::fs::create_dir_all(&src_root).map_err(|e| e.to_string())?;
        let tmp = src_root.join(format!(".tmp-{key}-{}-{}", &full[..12], unique_suffix()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        let res = export_tree(&bare_s, &full, &tmp).and_then(|_| refuse_escaping_symlinks(&tmp));
        if let Err(e) = res {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        if std::fs::rename(&tmp, &dest).is_err() {
            // a concurrent run finished first: its copy is identical, drop ours
            let _ = std::fs::remove_dir_all(&tmp);
            if !dest.is_dir() {
                return Err(format!("cannot create {}", dest.display()));
            }
        }
    }
    Ok((dest, full, bare))
}

/// A symlink whose target is absolute or leaves the exported tree would let a dependency read or write
/// outside its own sources; refuse such a tree.
fn refuse_escaping_symlinks(tree: &Path) -> Result<(), String> {
    use std::path::Component;
    fn walk(base: &Path, dir: &Path, depth: usize) -> Result<(), String> {
        for e in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            let ft = e.file_type().map_err(|e| e.to_string())?;
            if ft.is_symlink() {
                let t = std::fs::read_link(&p).map_err(|e| e.to_string())?;
                let mut d = depth as i64;
                let mut ok = !t.is_absolute();
                for c in t.components() {
                    match c {
                        Component::ParentDir => d -= 1,
                        Component::Normal(_) => d += 1,
                        Component::CurDir => {}
                        _ => ok = false,
                    }
                    if d < 0 {
                        ok = false;
                    }
                }
                if !ok {
                    let rel = p.strip_prefix(base).unwrap_or(&p);
                    return Err(format!("the dependency contains a symlink `{}` -> `{}` whose target is absolute or leaves the source tree; refusing it", rel.display(), t.display()));
                }
            } else if ft.is_dir() {
                walk(base, &p, depth + 1)?;
            }
        }
        Ok(())
    }
    walk(tree, tree, 0)?;
    // Chains of links defeat the lexical check (`a -> .` then `d -> a/a/../..`): resolve every link for real.
    let canon = std::fs::canonicalize(tree).map_err(|e| e.to_string())?;
    fn real(base: &Path, canon: &Path, dir: &Path) -> Result<(), String> {
        for e in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            let ft = e.file_type().map_err(|e| e.to_string())?;
            if ft.is_symlink() {
                let rel = p.strip_prefix(base).unwrap_or(&p).to_path_buf();
                match std::fs::canonicalize(&p) {
                    Ok(c) if c.starts_with(canon) => {}
                    Ok(c) => return Err(format!("the dependency contains a symlink `{}` that resolves to `{}`, which leaves the source tree; refusing it", rel.display(), c.display())),
                    Err(_) => return Err(format!("the dependency contains a symlink `{}` that does not resolve inside the source tree (dangling or looping); refusing it", rel.display())),
                }
            } else if ft.is_dir() {
                real(base, canon, &p)?;
            }
        }
        Ok(())
    }
    real(tree, &canon, tree)
}

/// A warning when the project sits in a git work tree that does not ignore `.wj-cache` (the bare repo would be
/// committed). Never an error: any git failure just means no warning.
pub fn cache_ignore_warning(root: &Path) -> Option<String> {
    let inside = Command::new("git").arg("-C").arg(root).args(["rev-parse", "--is-inside-work-tree"]).output().ok()?;
    if !inside.status.success() {
        return None;
    }
    let cache = root.join(".wj-cache");
    let ig = Command::new("git").arg("-C").arg(root).args(["check-ignore", "-q"]).arg(&cache).output().ok()?;
    if ig.status.code() == Some(1) {
        Some(format!("warning: {} is not ignored by git; add `.wj-cache/` to .gitignore so cached dependency repositories are never committed", cache.display()))
    } else {
        None
    }
}

/// `git archive <rev> | tar -x -C <out>`: plain files, no `.git`. `git archive` converts line ends by the user's
/// `core.autocrlf` (true in Git for Windows) and `core.eol`; both are fixed here so the export has the locked bytes.
fn export_tree(bare: &str, rev: &str, out: &Path) -> Result<(), String> {
    use std::process::Stdio;
    let mut a = Command::new("git")
        .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf"])
        .args(["--git-dir", bare, "archive", "--format=tar", "--end-of-options", rev])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git: {e}"))?;
    let t = Command::new("tar")
        .arg("-x")
        .arg("-C")
        .arg(out)
        .stdin(a.stdout.take().ok_or("git archive: no stdout")?)
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("cannot run tar: {e}"))?;
    let g = a.wait_with_output().map_err(|e| e.to_string())?;
    if !g.status.success() {
        return Err(format!("git archive {rev} failed: {}", String::from_utf8_lossy(&g.stderr).trim()));
    }
    if !t.status.success() {
        return Err(format!("tar failed: {}", String::from_utf8_lossy(&t.stderr).trim()));
    }
    Ok(())
}

fn has_windjammer_sources(root: &Path) -> bool {
    root.join("wj.toml").is_file()
        || root.join("src").join("lib.wj").is_file()
        || root.join("lib.wj").is_file()
        || root.join("src").join("mod.wj").is_file()
}

fn classify(root: &Path) -> DepKind {
    if has_windjammer_sources(root) || is_wj_build_output(root) {
        DepKind::Windjammer
    } else {
        DepKind::Rust
    }
}

/// Is the directory `dir` the output of `wj build` (generated Rust), as opposed to a hand-written Rust crate?
/// The one rule for that, shared by every consumer (ADR-0026). Two signals, either suffices:
/// - the generated `Cargo.toml` opens with the compiler's `# Auto-generated by Windjammer compiler` header. It
///   is written by every build, needs no `metadata.json` or sibling `wj.toml`, and `wj eject` strips it;
/// - the directory is named `build` and its parent is a Windjammer package (`../pkg/build`).
pub fn is_wj_build_output(dir: &Path) -> bool {
    let generated = std::fs::read_to_string(dir.join("Cargo.toml")).is_ok_and(|t| t.starts_with(crate::cargo_toml::runtime_alignment::GENERATED_HEADER));
    generated || (dir.file_name().is_some_and(|n| n == "build") && dir.parent().is_some_and(has_windjammer_sources))
}

/// Is the `path` dependency directory `dir` a Windjammer package (directly, or as the generated output of
/// one: `is_wj_build_output`)? The single rule for "Windjammer or Rust" that every consumer shares (ADR-0026).
pub fn is_windjammer_path_dep(dir: &Path) -> bool {
    classify(&package_of_build_output(dir.to_path_buf())) == DepKind::Windjammer
}

/// `path = "../pkg/build"` names the generated output of the Windjammer package `../pkg`: the package is the
/// dependency (its `src/` and `wj.toml`), not the Rust crate that was transpiled from it. Any other generated
/// output stays itself (it is Windjammer by `classify`, there is no source package to point at).
fn package_of_build_output(dir: PathBuf) -> PathBuf {
    if dir.file_name().is_some_and(|n| n == "build") && !has_windjammer_sources(&dir) && is_wj_build_output(&dir) {
        if let Some(parent) = dir.parent().filter(|p| has_windjammer_sources(p)) {
            return parent.to_path_buf();
        }
    }
    dir
}

/// Expand `${NAME}` and `${NAME:-default}` in a manifest `path`, so a location (a sibling checkout, the
/// ecosystem) is configurable per machine instead of baked into the manifest as `../name`.
pub fn expand_path_vars(raw: &str) -> Result<String, String> {
    expand_path_vars_with(raw, |k| crate::toolchain::env::get(k).filter(|v| !v.is_empty()))
}

pub fn expand_path_vars_with(raw: &str, get: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('}') else { return Err(format!("unterminated `${{` in path `{raw}`")) };
        let inner = &rest[i + 2..i + j];
        let (name, default) = match inner.split_once(":-") {
            Some((n, d)) => (n, Some(d)),
            None => (inner, None),
        };
        match get(name).or_else(|| default.map(str::to_string)) {
            Some(v) => out.push_str(&v),
            None => return Err(format!("path `{raw}` needs the environment variable {name}, which is not set")),
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// A manifest `path` resolved against `base`: variables expanded (left as written when they cannot be).
pub fn dep_path(base: &Path, raw: &str) -> PathBuf {
    let p = expand_path_vars(raw).unwrap_or_else(|_| raw.to_string());
    if Path::new(&p).is_absolute() { PathBuf::from(p) } else { base.join(p) }
}

/// A `${VAR}`-parameterised path dependency whose directory is missing.
struct MissingDep {
    name: String,
    why: String,
    raw: String,
    vars: Vec<String>,
}

fn missing_configurable(root: &Path) -> Vec<MissingDep> {
    let Ok(text) = std::fs::read_to_string(root.join("wj.toml")) else { return Vec::new() };
    let Ok(v) = text.parse::<toml::Value>() else { return Vec::new() };
    let Some(deps) = v.get("dependencies").and_then(|d| d.as_table()) else { return Vec::new() };
    let mut out = Vec::new();
    for (name, spec) in deps {
        let Some(raw) = spec.get("path").and_then(|x| x.as_str()) else { continue };
        if !raw.contains("${") {
            continue;
        }
        let vars: Vec<String> = raw.split("${").skip(1).filter_map(|s| s.split(['}', ':']).next()).map(str::to_string).collect();
        let why = match expand_path_vars(raw) {
            Err(e) => e,
            Ok(p) => {
                let dir = if Path::new(&p).is_absolute() { PathBuf::from(&p) } else { root.join(&p) };
                if dir.exists() {
                    continue;
                }
                format!("`{}` does not exist", dir.display())
            }
        };
        out.push(MissingDep { name: name.clone(), why, raw: raw.to_string(), vars });
    }
    out
}

fn one_message(m: &MissingDep) -> String {
    format!(
        "dependency `{}`: {}; set {} to the checkout that provides it (manifest path `{}`)",
        m.name,
        m.why,
        m.vars.join(" / "),
        m.raw
    )
}

/// One message per `${VAR}`-parameterised path dependency whose directory is missing, naming the variable to set.
pub fn missing_configurable_deps(root: &Path) -> Vec<String> {
    missing_configurable(root).iter().map(one_message).collect()
}

/// The `${VAR:-default}` default written in a manifest path for `var`, if any.
fn manifest_default(raw: &str, var: &str) -> Option<String> {
    let at = raw.find(&format!("${{{var}:-"))? + var.len() + 4;
    raw[at..].split('}').next().map(str::to_string)
}

/// What `wj check` prints: one message per set of variables, listing every dependency that is missing because of
/// them (a manifest with six dependencies under one variable gets one message that names the variable once).
pub fn missing_configurable_report(root: &Path) -> Vec<String> {
    let all = missing_configurable(root);
    let mut groups: Vec<(String, Vec<&MissingDep>)> = Vec::new();
    for m in &all {
        let key = m.vars.join(" / ");
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, g)) => g.push(m),
            None => groups.push((key, vec![m])),
        }
    }
    groups
        .into_iter()
        .map(|(vars, g)| {
            if let [only] = g.as_slice() {
                return one_message(only);
            }
            let names: Vec<String> = g.iter().map(|m| format!("`{}`", m.name)).collect();
            let mut defaults: Vec<String> = g.iter().flat_map(|m| m.vars.iter().filter_map(|v| manifest_default(&m.raw, v))).collect();
            defaults.sort();
            defaults.dedup();
            let default = if defaults.is_empty() {
                String::new()
            } else {
                format!(" The manifest default is `{}`.", defaults.join("`, `"))
            };
            format!(
                "{} dependencies are missing: {}. Set {vars} to the checkout that provides them.{default}",
                g.len(),
                names.join(", ")
            )
        })
        .collect()
}

/// Direct dependencies of the project at `root` (`[dependencies]`), git ones fetched and locked.
/// With a `wj.lock` present the lock decides: a git dependency whose manifest `rev` or url no longer matches its
/// entry is an error naming `wj lock update`, never a silent rewrite. The lock is (re)generated in full (every
/// package, hashes, dependency order) only when a git dependency was resolved without a pin.
pub fn resolve(root: &Path) -> Result<Vec<DepNode>, String> {
    let mut lock = lock::read(root);
    let mut dirty = false;
    let out = resolve_in(root, root, &mut lock, Policy::Follow, &mut dirty)?;
    if dirty {
        lock::sync(root)?;
    }
    Ok(out)
}

/// The dependencies declared by the manifest in `dir`. Git checkouts live in the cache of `cache_root` (the project
/// being built), so a dependency's own dependencies resolve into the same cache.
pub(crate) fn resolve_in(cache_root: &Path, dir: &Path, lock: &mut BTreeMap<String, LockEntry>, policy: Policy, dirty: &mut bool) -> Result<Vec<DepNode>, String> {
    resolve_table_in(cache_root, dir, lock, policy, dirty, "dependencies")
}

/// One Windjammer package of a build: its node, its package directory and the package directories of its own
/// Windjammer dependencies. Directories are canonical, so one package has one spelling however it was reached
/// (`app/../core` and `app/../adapter/../core` are the same step).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildStep {
    pub node: DepNode,
    pub dir: PathBuf,
    pub depends_on: Vec<PathBuf>,
    /// Every dependency the package's own `wj.toml` declares (Windjammer and Rust), its paths resolved against
    /// that manifest's directory.
    pub declares: Vec<DepNode>,
}

/// The dependency graph of the project at `root`: what its own manifest declares and every Windjammer package it
/// reaches. The one resolution both execution paths use: the compiled build generates one crate per step
/// ([`build_order`]), the interpreter mounts one source crate per step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageGraph {
    /// The project's own dependencies (with `[dev-dependencies]` when asked for).
    pub declares: Vec<DepNode>,
    /// Canonical directories of the project's direct Windjammer dependencies.
    pub depends_on: Vec<PathBuf>,
    /// Every Windjammer package reached, direct and transitive, dependencies before dependents.
    pub steps: Vec<BuildStep>,
}

/// Every Windjammer package the project at `root` reaches (direct and transitive), dependencies before dependents.
/// A package reached along several paths (a diamond) appears once, keyed by its canonical directory, so a compiled
/// build generates one crate per package and every dependent links that one crate. Siblings are visited in name order.
pub fn build_order(root: &Path) -> Result<Vec<BuildStep>, String> {
    package_graph(root, false).map(|g| g.steps)
}

/// The graph of [`build_order`] with the project's own declarations. `with_dev`: the project's `[dev-dependencies]`
/// join its `[dependencies]` (what its tests see; a dependency's own dev-dependencies are never part of a build).
/// Each manifest's paths resolve against its own directory, and git checkouts share the project's cache and lock.
pub fn package_graph(root: &Path, with_dev: bool) -> Result<PackageGraph, String> {
    fn key(dir: &Path) -> PathBuf {
        std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
    }
    struct Walk<'a> {
        cache_root: &'a Path,
        lock: BTreeMap<String, LockEntry>,
        dirty: bool,
        seen: Vec<PathBuf>,
        stack: Vec<PathBuf>,
        out: Vec<BuildStep>,
    }
    fn visit(w: &mut Walk<'_>, mut direct: Vec<DepNode>) -> Result<Vec<PathBuf>, String> {
        direct.sort_by(|a, b| a.name.cmp(&b.name));
        let mut roots = Vec::new();
        for node in direct.into_iter().filter(|n| n.kind == DepKind::Windjammer) {
            let Some(dep_root) = node.root.clone() else { continue };
            let k = key(&dep_root);
            if w.stack.contains(&k) {
                return Err(format!("dependency cycle through `{}` ({})", node.name, dep_root.display()));
            }
            roots.push(k.clone());
            if w.seen.contains(&k) {
                continue;
            }
            w.seen.push(k.clone());
            w.stack.push(k.clone());
            let declares = resolve_in(w.cache_root, &dep_root, &mut w.lock, Policy::Follow, &mut w.dirty);
            let depends_on = declares.clone().and_then(|d| visit(w, d));
            w.stack.pop();
            w.out.push(BuildStep { node, dir: k, depends_on: depends_on?, declares: declares? });
        }
        Ok(roots)
    }
    let mut w = Walk { cache_root: root, lock: lock::read(root), dirty: false, seen: Vec::new(), stack: vec![key(root)], out: Vec::new() };
    let mut declares = resolve_in(root, root, &mut w.lock, Policy::Follow, &mut w.dirty)?;
    if with_dev {
        for dev in resolve_table_in(root, root, &mut w.lock, Policy::Follow, &mut w.dirty, "dev-dependencies")? {
            if !declares.iter().any(|n| n.name == dev.name) {
                declares.push(dev);
            }
        }
    }
    let depends_on = visit(&mut w, declares.clone())?;
    if w.dirty {
        lock::sync(root)?;
    }
    Ok(PackageGraph { declares, depends_on, steps: w.out })
}

fn resolve_table_in(cache_root: &Path, dir: &Path, lock: &mut BTreeMap<String, LockEntry>, policy: Policy, dirty: &mut bool, table: &str) -> Result<Vec<DepNode>, String> {
    let root = dir;
    let manifest = root.join("wj.toml");
    let Ok(text) = std::fs::read_to_string(&manifest) else { return Ok(Vec::new()) };
    let v: toml::Value = text.parse().map_err(|e| format!("{}: {}", manifest.display(), e))?;
    let mut out = Vec::new();
    let Some(deps) = v.get(table).and_then(|d| d.as_table()) else { return Ok(out) };
    for (name, spec) in deps {
        let s = |k: &str| spec.get(k).and_then(|x| x.as_str()).map(str::to_string);
        if let Some(p) = s("path") {
            if let Some(msg) = missing_configurable_deps(root).into_iter().find(|m| m.starts_with(&format!("dependency `{name}`:"))) {
                return Err(msg);
            }
            let p = expand_path_vars(&p).map_err(|e| format!("dependency `{name}`: {e}"))?;
            let dir = if Path::new(&p).is_absolute() { PathBuf::from(&p) } else { root.join(&p) };
            let dir = package_of_build_output(dir);
            out.push(DepNode { name: name.clone(), kind: classify(&dir), root: Some(dir), rev: None, source: format!("path+{p}"), git_dir: None });
        } else if let Some(url) = s("git") {
            let source = format!("git+{url}");
            let locked = lock.get(name);
            if policy == Policy::Follow {
                if let Some(l) = locked {
                    if l.source != source {
                        return Err(format!("dependency `{name}`: wj.toml now says {source} but {LOCKFILE} records {}; run `wj lock update` to re-resolve it", l.source));
                    }
                    if let Some(r) = s("rev") {
                        if l.rev != r && !(r.len() >= 4 && l.rev.starts_with(&r.to_ascii_lowercase())) {
                            return Err(format!("dependency `{name}`: wj.toml pins rev {r} but {LOCKFILE} records {}; run `wj lock update` to move the lock to the new revision", l.rev));
                        }
                    }
                }
            }
            // The lock's full sha wins over a short wj.toml rev (git would resolve a branch named like the short rev first).
            let locked_sha = if policy == Policy::Follow { locked.filter(|e| e.source == source).map(|e| e.rev.clone()) } else { None };
            let pinned = match (s("rev"), locked_sha) {
                (Some(r), Some(l)) if l.starts_with(&r.to_ascii_lowercase()) => Some(l),
                (Some(r), _) => Some(r),
                (None, l) => l,
            };
            let (dir, commit, git_dir) = checkout(cache_root, &url, s("branch").as_deref(), pinned.as_deref(), dir == cache_root)
                .map_err(|e| format!("dependency `{name}`: {e}"))?;
            if let Some(r) = s("rev") {
                if !commit.starts_with(&r.to_ascii_lowercase()) {
                    return Err(format!("dependency `{name}`: rev {r} resolved to {commit}, which does not start with it; use the full commit sha"));
                }
            }
            let prev = lock.get(name).cloned();
            let entry = LockEntry { source: source.clone(), rev: commit.clone(), hash: prev.as_ref().filter(|p| p.rev == commit).map(|p| p.hash.clone()).unwrap_or_default(), dependencies: prev.map(|p| p.dependencies).unwrap_or_default() };
            if lock.get(name).map(|l| (&l.source, &l.rev)) != Some((&entry.source, &entry.rev)) {
                lock.insert(name.clone(), entry);
                *dirty = true;
            }
            out.push(DepNode { name: name.clone(), kind: classify(&dir), root: Some(dir), rev: Some(commit), source, git_dir: Some(git_dir) });
        } else {
            out.push(DepNode { name: name.clone(), kind: DepKind::Rust, root: None, rev: None, source: "registry".into(), git_dir: None });
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "../../tests/common/plain_paths.rs"]
mod plain_paths;

#[cfg(test)]
mod tests {
    use super::plain_paths::file_url;
    use super::*;

    fn write(root: &Path, rel: &str, s: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn build_output_path_resolves_to_its_windjammer_package() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "app/wj.toml", "[package]\nname = \"app\"\n\n[dependencies]\nwj_x = { path = \"../pkg/build\" }\nraw = { path = \"../raw/build\" }\n");
        write(r, "pkg/wj.toml", "[package]\nname = \"pkg\"\n");
        write(r, "pkg/src/lib.wj", "pub fn f() -> int { 1 }\n");
        write(r, "pkg/build/Cargo.toml", "[package]\nname = \"pkg\"\n");
        write(r, "raw/build/Cargo.toml", "[package]\nname = \"raw\"\n");
        let g = resolve(&r.join("app")).unwrap();
        let x = g.iter().find(|n| n.name == "wj_x").unwrap();
        assert_eq!(x.kind, DepKind::Windjammer);
        assert!(x.root.as_ref().unwrap().ends_with("pkg"));
        assert!(x.lib_entry().is_some());
        assert_eq!(g.iter().find(|n| n.name == "raw").unwrap().kind, DepKind::Rust);
    }

    #[test]
    fn generated_output_without_a_sibling_package_is_windjammer_and_real_rust_stays_rust() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let header = "# Auto-generated by Windjammer compiler - do not edit manually\n[package]\nname = \"gen\"\n";
        // bare `wj build` output, metadata.json deleted, no sibling wj.toml
        write(r, "cookie_build/Cargo.toml", header);
        write(r, "cookie_build/lib.rs", "pub fn f() {}\n");
        // the same with metadata.json present
        write(r, "with_meta/Cargo.toml", header);
        write(r, "with_meta/metadata.json", "{}");
        // `../pkg/build` of a package, hand-written manifest
        write(r, "pkg/wj.toml", "[package]\nname = \"pkg\"\n");
        write(r, "pkg/build/Cargo.toml", "[package]\nname = \"pkg\"\n");
        // a real Rust crate, and a build/ dir with no Windjammer parent, and an ejected project
        write(r, "real/Cargo.toml", "[package]\nname = \"real\"\n");
        write(r, "real/src/lib.rs", "pub fn g() {}\n");
        write(r, "raw/build/Cargo.toml", "[package]\nname = \"raw\"\n");
        write(r, "ejected/Cargo.toml", "# Ejected from Windjammer 0.1 with `wj eject`.\n[package]\nname = \"e\"\n");
        assert!(is_wj_build_output(&r.join("cookie_build")));
        assert!(is_wj_build_output(&r.join("with_meta")));
        assert!(is_wj_build_output(&r.join("pkg/build")));
        assert!(!is_wj_build_output(&r.join("real")));
        assert!(!is_wj_build_output(&r.join("raw/build")));
        assert!(!is_wj_build_output(&r.join("ejected")));
        for w in ["cookie_build", "with_meta", "pkg/build"] {
            assert!(is_windjammer_path_dep(&r.join(w)), "{w}");
        }
        for rust in ["real", "raw/build", "ejected"] {
            assert!(!is_windjammer_path_dep(&r.join(rust)), "{rust}");
        }
    }

    #[test]
    fn path_dependencies_are_classified_by_their_files() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "app/wj.toml", "[package]\nname = \"app\"\n\n[dependencies]\ntext-kit = { path = \"../text_kit\" }\nffi_crate = { path = \"../ffi\" }\nserde = \"1\"\n");
        write(r, "text_kit/wj.toml", "[package]\nname = \"text-kit\"\n");
        write(r, "text_kit/src/lib.wj", "pub fn shout(s: string) -> string { s }\n");
        write(r, "ffi/Cargo.toml", "[package]\nname = \"ffi_crate\"\n");
        let g = resolve(&r.join("app")).unwrap();
        let kinds: Vec<(String, DepKind)> = g.iter().map(|n| (n.crate_name(), n.kind.clone())).collect();
        assert!(kinds.contains(&("text_kit".into(), DepKind::Windjammer)));
        assert!(kinds.contains(&("ffi_crate".into(), DepKind::Rust)));
        assert!(kinds.contains(&("serde".into(), DepKind::Rust)));
        let tk = g.iter().find(|n| n.name == "text-kit").unwrap();
        assert_eq!(tk.lib_entry().unwrap(), r.join("app/../text_kit/src/lib.wj"));
    }

    #[test]
    fn path_variables_expand_with_defaults_and_report_what_is_missing() {
        let env = |k: &str| if k == "WJ_ECOSYSTEM" { Some("/opt/eco".to_string()) } else { None };
        assert_eq!(expand_path_vars_with("${WJ_ECOSYSTEM:-../../eco}/packages/x", env).unwrap(), "/opt/eco/packages/x");
        assert_eq!(expand_path_vars_with("${NOPE:-../../eco}/packages/x", env).unwrap(), "../../eco/packages/x");
        assert_eq!(expand_path_vars_with("../plain", env).unwrap(), "../plain");
        let e = expand_path_vars_with("${NOPE}/x", env).unwrap_err();
        assert!(e.contains("NOPE") && e.contains("not set"), "{e}");
    }

    #[test]
    fn missing_configurable_dependency_names_the_variable_to_set() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("wj.toml"),
            "[package]\nname = \"p\"\n\n[dependencies]\neco = { path = \"${WJ_TEST_UNSET_ECO:-nowhere}/packages/eco\" }\nplain = { path = \"../elsewhere\" }\n",
        )
        .unwrap();
        let msgs = missing_configurable_deps(d.path());
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains("WJ_TEST_UNSET_ECO") && msgs[0].contains("`eco`"), "{msgs:?}");
        assert!(resolve(d.path()).unwrap_err().contains("WJ_TEST_UNSET_ECO"));
    }

    #[test]
    fn many_missing_dependencies_under_one_variable_make_one_message() {
        let d = tempfile::tempdir().unwrap();
        let mut toml = String::from("[package]\nname = \"p\"\n\n[dependencies]\n");
        for n in ["a", "b", "c"] {
            toml.push_str(&format!("{n} = {{ path = \"${{WJ_TEST_UNSET_ECO:-../eco}}/packages/{n}\" }}\n"));
        }
        toml.push_str("d = { path = \"${WJ_TEST_UNSET_OTHER}/d\" }\n");
        std::fs::write(d.path().join("wj.toml"), toml).unwrap();
        let msgs = missing_configurable_report(d.path());
        assert_eq!(msgs.len(), 2, "{msgs:?}");
        let eco = msgs.iter().find(|m| m.contains("WJ_TEST_UNSET_ECO")).unwrap();
        assert_eq!(eco.matches("WJ_TEST_UNSET_ECO").count(), 1, "{eco}");
        assert!(eco.contains("`a`") && eco.contains("`b`") && eco.contains("`c`") && eco.contains("`../eco`"), "{eco}");
        assert!(msgs.iter().any(|m| m.starts_with("dependency `d`")), "a single missing dependency keeps its own message");
        assert_eq!(missing_configurable_deps(d.path()).len(), 4, "resolve still gets one message per dependency");
    }

    #[test]
    fn git_dependency_is_cloned_once_and_pinned_in_the_lockfile() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::env::set_var("WJ_HOME", r.join("home"));
        write(r, "lib/src/lib.wj", "pub fn v() -> int { 1 }\n");
        let g = |args: &[&str]| git(args, Some(&r.join("lib"))).unwrap();
        g(&["init", "-q"]);
        g(&["-c", "user.email=t@t", "-c", "user.name=t", "add", "."]);
        g(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "one"]);
        let first = g(&["rev-parse", "HEAD"]);
        let url = file_url(&r.join("lib"));
        write(r, "app/wj.toml", &format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{url}\" }}\n"));
        let n = resolve(&r.join("app")).unwrap();
        assert_eq!(n[0].rev.as_deref(), Some(first.as_str()));
        assert!(std::fs::read_to_string(r.join("app/wj.lock")).unwrap().contains(&first));
        // a new upstream commit is NOT picked up while the lock pins the old one
        write(r, "lib/src/lib.wj", "pub fn v() -> int { 2 }\n");
        g(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qam", "two"]);
        let n2 = resolve(&r.join("app")).unwrap();
        assert_eq!(n2[0].rev.as_deref(), Some(first.as_str()));
        let src = std::fs::read_to_string(n2[0].lib_entry().unwrap()).unwrap();
        assert!(src.contains("{ 1 }"), "locked checkout must stay at the pinned commit: {src}");
        std::env::remove_var("WJ_HOME");
    }
}
