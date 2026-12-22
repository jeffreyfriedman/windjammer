//! `wj.lock` (ADR-0010, option A): the exact packages a project builds against.
//!
//! One entry per package of the whole graph (the project's dependencies and theirs), listed dependencies first. A path
//! dependency records the SHA-256 of its files; a git dependency records the commit and the hash of its tree. The
//! registry is deferred (ADR-0010), so version-only (Cargo) dependencies are not recorded: `Cargo.lock` owns those.
//!
//! * `wj lock update` re-resolves everything (floating git dependencies move to their branch head) and writes the file;
//! * `wj lock check` and `wj build --locked` fail when the graph no longer matches the file;
//! * a plain `wj build` / `wj run` follows the file: git dependencies stay at the recorded commit, a manifest that
//!   disagrees with it is an error, and path dependencies whose files changed since the lock are reported as a warning
//!   (they are under development; `--locked` makes it an error).

use super::graph::{self, DepKind, DepNode};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const LOCKFILE: &str = "wj.lock";
pub const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Recorded commits win; a manifest that disagrees is an error.
    Follow,
    /// Manifest wins; unpinned git dependencies move to their branch head.
    Refresh,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockEntry {
    pub source: String,
    /// Git commit (empty for a path dependency).
    pub rev: String,
    /// `sha256:<hex>` of a path dependency's files, `git-tree:<sha>` of a git dependency's tree; empty in a version 1 lock.
    pub hash: String,
    /// Names of the entries this package depends on.
    pub dependencies: Vec<String>,
}

/// A whole lock in file order (dependencies first).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lock {
    pub packages: Vec<(String, LockEntry)>,
}

pub fn read(root: &Path) -> BTreeMap<String, LockEntry> {
    read_lock(root).packages.into_iter().collect()
}

pub fn read_lock(root: &Path) -> Lock {
    let mut out = Lock::default();
    let Ok(text) = std::fs::read_to_string(root.join(LOCKFILE)) else { return out };
    let Ok(v) = text.parse::<toml::Value>() else { return out };
    for p in v.get("package").and_then(|p| p.as_array()).into_iter().flatten() {
        let get = |k: &str| p.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let dependencies = p.get("dependencies").and_then(|d| d.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        out.packages.push((get("name"), LockEntry { source: get("source"), rev: get("rev"), hash: get("hash"), dependencies }));
    }
    out
}

/// The file text: deterministic, so two runs over the same graph write the same bytes.
pub fn render(lock: &Lock) -> String {
    let mut s = format!("# wj.lock: written by `wj lock update`; commit it. Packages are listed dependencies first.\nversion = {VERSION}\n");
    for (name, e) in &lock.packages {
        s.push_str(&format!("\n[[package]]\nname = \"{name}\"\nsource = \"{}\"\n", e.source));
        if !e.rev.is_empty() {
            s.push_str(&format!("rev = \"{}\"\n", e.rev));
        }
        if !e.hash.is_empty() {
            s.push_str(&format!("hash = \"{}\"\n", e.hash));
        }
        if !e.dependencies.is_empty() {
            let d: Vec<String> = e.dependencies.iter().map(|x| format!("\"{x}\"")).collect();
            s.push_str(&format!("dependencies = [{}]\n", d.join(", ")));
        }
    }
    s
}

/// What one hashed entry is.
enum Kind {
    /// A regular file (`exec`: the executable bit).
    File { exec: bool },
    /// A symlink: the link text stands for it, as in `git archive`.
    Link,
    /// A submodule: the pinned commit id stands for it.
    Gitlink(Vec<u8>),
}

/// One hashed item: the path relative to the package (bytes, `/` separators), where it lives, and what it is.
struct Item {
    rel: Vec<u8>,
    abs: PathBuf,
    kind: Kind,
}

#[cfg(unix)]
fn path_bytes(p: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    p.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(p: &Path) -> Vec<u8> {
    p.to_string_lossy().replace('\\', "/").into_bytes()
}

#[cfg(unix)]
fn path_from_bytes(b: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(b))
}

#[cfg(not(unix))]
fn path_from_bytes(b: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(b).to_string())
}

/// True when `dir` or one of its ancestors holds a `.git` (a directory, or the file of a worktree or submodule).
fn inside_git_work_tree(dir: &Path) -> bool {
    let abs = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    abs.ancestors().any(|a| a.join(".git").exists())
}

/// Files wj itself writes into a package: its output and cache directories and the build-in-progress marker (declared in
/// `super`). They are never package content even when git does not ignore them. Nothing else is filtered by name:
/// whether an untracked file counts is git's call (`.gitignore`, `.git/info/exclude`, `core.excludesFile`).
fn is_wj_output(rel: &[u8]) -> bool {
    let s = String::from_utf8_lossy(rel);
    let mut parts = s.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            return part == super::WJ_BUILDING_MARKER;
        }
        if super::WJ_OUTPUT_DIRS.contains(&part) {
            return true;
        }
    }
    false
}

/// The variables that point git at a repository, index, object store, config or namespace: git's own list of what a
/// hook must unset before it works on another repository (`git rev-parse --local-env-vars`; `GIT_INTERNAL_SUPER_PREFIX`
/// is listed by older git) plus `GIT_NAMESPACE`. wj started from a hook or `git rebase -x` inherits them, and they would
/// make the hash read the calling repository. They are removed from the child by name, so nothing here reads the
/// environment. A unit test checks that the installed git lists nothing this misses.
const REPOSITORY_VARS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
];

/// A git command rooted at `dir` without the calling repository's variables ([`REPOSITORY_VARS`]) and with the file
/// system monitor off.
fn git_cmd(dir: &Path, git: &str) -> std::process::Command {
    let mut c = std::process::Command::new(git);
    for k in REPOSITORY_VARS {
        c.env_remove(k);
    }
    c.arg("-C").arg(dir).args(["-c", "core.fsmonitor=false"]);
    c
}

fn git_out(dir: &Path, git: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = git_cmd(dir, git).args(args).output().map_err(|e| {
        format!(
            "cannot hash {}: it is inside a git work tree but `{git}` failed to run: {e}",
            dir.display()
        )
    })?;
    if !o.status.success() {
        return Err(format!("cannot hash {}: `git {}` failed: {} (a `safe.directory` or ownership problem shows up here too)", dir.display(), args.join(" "), String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(o.stdout)
}

/// The package's files from git: the index entries under `dir` (`git ls-files -s -z`) plus untracked files that are not
/// ignored (`--others --exclude-standard`), minus wj's own output. Paths are relative to `dir`, raw bytes. `Ok(None)` when `dir`
/// is not inside a git work tree or git lists nothing. Inside a work tree any git failure is an error: a lock must never
/// depend on whether git happened to work.
fn git_items(dir: &Path, git: &str) -> Result<Option<Vec<Item>>, String> {
    if !inside_git_work_tree(dir) {
        return Ok(None);
    }
    let mut items = Vec::new();
    for rec in git_out(dir, git, &["ls-files", "-s", "-z", "--", "."])?
        .split(|b| *b == 0)
        .filter(|r| !r.is_empty())
    {
        // "<mode> <sha> <stage>\t<path>"
        let tab = rec
            .iter()
            .position(|b| *b == b'\t')
            .ok_or_else(|| format!("unexpected `git ls-files -s` record in {}", dir.display()))?;
        let meta = String::from_utf8_lossy(&rec[..tab]).to_string();
        let rel = rec[tab + 1..].to_vec();
        let mut f = meta.split(' ');
        let (mode, sha, stage) = (
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
        );
        if stage != "0" {
            return Err(format!(
                "cannot hash {}: `{}` has unresolved merge conflicts",
                dir.display(),
                String::from_utf8_lossy(&rel)
            ));
        }
        let kind = match mode {
            "160000" => Kind::Gitlink(sha.as_bytes().to_vec()),
            "120000" => Kind::Link,
            m => Kind::File {
                exec: m == "100755",
            },
        };
        items.push(Item {
            abs: dir.join(path_from_bytes(&rel)),
            rel,
            kind,
        });
    }
    for rel in git_out(
        dir,
        git,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?
    .split(|b| *b == 0)
    .filter(|r| !r.is_empty())
    {
        if rel.ends_with(b"/") || is_wj_output(rel) {
            continue; // a nested repository, or wj's own output
        }
        let abs = dir.join(path_from_bytes(rel));
        let kind = if std::fs::symlink_metadata(&abs)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            Kind::Link
        } else {
            Kind::File {
                exec: fs_exec(&abs),
            }
        };
        items.push(Item {
            abs,
            rel: rel.to_vec(),
            kind,
        });
    }
    Ok(if items.is_empty() { None } else { Some(items) })
}

#[cfg(unix)]
fn fs_exec(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn fs_exec(p: &Path) -> bool {
    let _ = p;
    false
}

/// Whether the file system carries an executable bit that can drift from the index (so a tracked file is re-read).
#[cfg(unix)]
fn fs_has_exec_bit() -> bool {
    true
}

#[cfg(not(unix))]
fn fs_has_exec_bit() -> bool {
    false
}

/// One path in the C-quoted form `git hash-object --stdin-paths` reads (so newlines and quotes in names are safe).
fn c_quote(rel: &[u8]) -> Vec<u8> {
    let mut o = vec![b'"'];
    for &b in rel {
        match b {
            b'"' => o.extend_from_slice(b"\\\""),
            b'\\' => o.extend_from_slice(b"\\\\"),
            0x20..=0x7e => o.push(b),
            _ => o.extend_from_slice(format!("\\{b:03o}").as_bytes()),
        }
    }
    o.push(b'"');
    o
}

/// The blob ids git computes for these files as they are in the working tree, in order: `git hash-object
/// --stdin-paths` applies `.gitattributes` (`text`, `-text`, `binary`, `eol`), git's own binary detection and any clean
/// filter exactly as `git add` would.
///
/// `--stdin-paths` reads each path relative to the work tree's top, not to `dir`, so each one is `dir`'s prefix (`git
/// rev-parse --show-prefix`, always `/`-separated) plus its path under `dir`. No absolute path is built: on Windows a
/// canonical path has the `\\?\` verbatim prefix, which git does not read as a path inside the work tree.
fn blob_ids(dir: &Path, git: &str, rels: &[&[u8]]) -> Result<Vec<String>, String> {
    if rels.is_empty() {
        return Ok(Vec::new());
    }
    let mut prefix = git_out(dir, git, &["rev-parse", "--show-prefix"])?;
    if prefix.last() == Some(&b'\n') {
        prefix.pop();
    }
    let mut child = git_cmd(dir, git)
        .args(["hash-object", "--stdin-paths"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "cannot hash {}: it is inside a git work tree but `{git}` failed to run: {e}",
                dir.display()
            )
        })?;
    let mut stdin = child.stdin.take().expect("piped");
    let input: Vec<u8> = rels
        .iter()
        .flat_map(|r| {
            let mut from_top = prefix.clone();
            from_top.extend_from_slice(r);
            c_quote(&from_top).into_iter().chain(std::iter::once(b'\n'))
        })
        .collect();
    let narration = crate::narration::current();
    let writer = std::thread::spawn(move || {
        narration.within(|| {
            use std::io::Write;
            let _ = stdin.write_all(&input);
        })
    });
    let o = child
        .wait_with_output()
        .map_err(|e| format!("cannot hash {}: {e}", dir.display()))?;
    let _ = writer.join();
    if !o.status.success() {
        return Err(format!(
            "cannot hash {}: `git hash-object` failed: {}",
            dir.display(),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    let ids: Vec<String> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    if ids.len() != rels.len() {
        return Err(format!(
            "cannot hash {}: `git hash-object` returned {} ids for {} files",
            dir.display(),
            ids.len(),
            rels.len()
        ));
    }
    Ok(ids)
}

/// The id git gives a blob of these bytes in a SHA-1 repository: SHA-1 of `blob <len>\0` and the bytes. Outside git it
/// stands in for `git hash-object`, so the walk and the git listing digest an unconverted file the same way.
fn git_blob_id(bytes: &[u8]) -> String {
    let mut h = sha1::Sha1::new();
    h.update(format!("blob {}\0", bytes.len()).as_bytes());
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 over the files of a package directory: sorted relative paths, kinds and content digests.
///
/// Inside a git work tree the package is what git would ship plus what is about to be added:
/// * every tracked file (`git ls-files`) and every untracked file that git does not ignore (`.gitignore`,
///   `.git/info/exclude`, `core.excludesFile`), except what wj itself writes (`super::WJ_OUTPUT_DIRS`, the
///   `.wj-building` marker): a new source file is content from the day it is written. Whatever git sees as untracked and
///   unignored is content, so tooling directories (`.claude/`) and editor droppings (`.DS_Store`) belong in `.gitignore`;
/// * a file's content is the blob id `git hash-object` gives its working-tree bytes, so an edit is drift even before it
///   is staged and git itself decides what a text file is: `.gitattributes` (`text`, `-text`, `binary`, `eol`), its
///   binary detection (NUL, lone CR) and clean filters all apply. A CRLF-only edit is therefore invisible in a file git
///   treats as text with eol conversion (a Windows autocrlf checkout hashes like a Unix one) and is drift in a `-text`
///   or binary file. `ls-files` itself does no conversion; `core.autocrlf` and `.gitattributes` are read from the
///   repository and the user's git config, as for `git add`. Known limit: a clean filter that is not installed (Git LFS
///   on a machine without git-lfs) hashes the pointer, not the large file;
/// * the executable bit is part of the hash (the file mode on Unix, so an unstaged `chmod +x` is drift; the index mode
///   elsewhere);
/// * a symlink hashes its link text (as `git archive` stores it), never the file it points at; a submodule hashes its
///   pinned commit id; a tracked file missing from the working tree is an error;
/// * paths are read as raw bytes (`-z`), so non-UTF-8 names are exact; the calling repository's variables
///   (`REPOSITORY_VARS`) are dropped from git's environment.
///
/// Inside a work tree a git failure (git missing, corrupt index, conflicts, ownership) is an error, not a fallback. The
/// directory walk is used only when there is no `.git` above `dir` or git lists nothing (a `git archive` or tarball
/// export, a package whose files are all ignored such as generated output): it counts every file and symlink except
/// `.git` and wj's own output, and digests each file as the git blob id of its bytes (`git_blob_id`). So a lock written
/// in a checkout holds in an export of the same commit (`wj lock check`, `wj build --locked` in Docker or from a
/// tarball): the export's files are the committed blobs. Known limits of that equality: a repository in git's SHA-256
/// object format (its ids are not SHA-1), a file the export converts on the way out (`eol=crlf`, `export-subst`,
/// `export-ignore`, and every text file when `git archive` runs with `core.autocrlf=true`, the Git for Windows default: export with
/// `git -c core.autocrlf=false archive`), a submodule (an export has no pin) and, off Unix, the executable bit (an export has no mode).
pub fn dir_hash(dir: &Path) -> Result<String, String> {
    dir_hash_with_git(dir, "git")
}

fn dir_hash_with_git(dir: &Path, git: &str) -> Result<String, String> {
    // Work from the ordinary form of a canonical Windows path: the items below join `/`-separated paths onto `dir`,
    // which a verbatim `\\?\C:\..` path does not resolve, and git gets `dir` in `-C`.
    let plain = crate::platform::plain_path(dir.to_path_buf());
    let dir = plain.as_path();
    fn walk(dir: &Path, base: &Path, out: &mut Vec<Item>) -> Result<(), String> {
        let rd = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        for e in rd.flatten() {
            let p = e.path();
            let rel = path_bytes(p.strip_prefix(base).unwrap_or(&p));
            let ft = e.file_type().map_err(|e| e.to_string())?;
            if ft.is_dir() {
                if rel != b".git" && !is_wj_output(&[rel.as_slice(), b"/x"].concat()) {
                    walk(&p, base, out)?;
                }
            } else if (ft.is_file() || ft.is_symlink()) && !is_wj_output(&rel) {
                let kind = if ft.is_symlink() {
                    Kind::Link
                } else {
                    Kind::File { exec: fs_exec(&p) }
                };
                out.push(Item { rel, abs: p, kind });
            }
        }
        Ok(())
    }
    let (mut items, in_git) = match git_items(dir, git)? {
        Some(i) => (i, true),
        None => {
            let mut v = Vec::new();
            walk(dir, dir, &mut v)?;
            (v, false)
        }
    };
    items.sort_by(|a, b| a.rel.cmp(&b.rel));
    // what each item is now (a tracked file may be gone, or have turned into a link or a directory)
    for it in &mut items {
        if matches!(it.kind, Kind::Gitlink(_)) {
            continue;
        }
        let md = std::fs::symlink_metadata(&it.abs).map_err(|e| {
            format!(
                "tracked file {} is missing or unreadable ({e}); restore it or `git rm` it",
                it.abs.display()
            )
        })?;
        if md.file_type().is_symlink() {
            it.kind = Kind::Link;
        } else if md.is_dir() {
            return Err(format!("{} is now a directory", it.abs.display()));
        } else if matches!(it.kind, Kind::Link) {
            it.kind = Kind::File {
                exec: fs_exec(&it.abs),
            };
        } else if fs_has_exec_bit() {
            it.kind = Kind::File {
                exec: fs_exec(&it.abs),
            }; // an unstaged chmod is drift; elsewhere the index mode stands
        }
    }
    let file_idx: Vec<usize> = (0..items.len())
        .filter(|i| matches!(items[*i].kind, Kind::File { .. }))
        .collect();
    let digests: Vec<String> = if in_git {
        blob_ids(
            dir,
            git,
            &file_idx
                .iter()
                .map(|i| items[*i].rel.as_slice())
                .collect::<Vec<_>>(),
        )?
    } else {
        file_idx
            .iter()
            .map(|i| {
                std::fs::read(&items[*i].abs)
                    .map(|b| git_blob_id(&b))
                    .map_err(|e| format!("cannot read {}: {e}", items[*i].abs.display()))
            })
            .collect::<Result<_, _>>()?
    };
    let mut next = digests.into_iter();
    let mut h = Sha256::new();
    for it in &items {
        let (tag, bytes): (u8, Vec<u8>) = match &it.kind {
            Kind::File { exec } => (
                if *exec { b'x' } else { b'f' },
                next.next().unwrap_or_default().into_bytes(),
            ),
            Kind::Link => (
                b'l',
                path_bytes(
                    &std::fs::read_link(&it.abs)
                        .map_err(|e| format!("cannot read link {}: {e}", it.abs.display()))?,
                ),
            ),
            Kind::Gitlink(sha) => (b'g', sha.clone()),
        };
        h.update(&it.rel);
        h.update([0, tag]);
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Ok(format!("sha256:{}", h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

fn entry_of(n: &DepNode, deps: Vec<String>) -> Result<LockEntry, String> {
    let root = n.root.as_ref().ok_or_else(|| format!("dependency `{}` has no directory", n.name))?;
    match &n.rev {
        Some(rev) => {
            let gd = n.git_dir.as_ref().ok_or_else(|| format!("dependency `{}` has no git directory", n.name))?;
            let tree = graph::git(&["--git-dir", &gd.to_string_lossy(), "rev-parse", "--verify", "--end-of-options", &format!("{rev}^{{tree}}")], None).map_err(|e| format!("dependency `{}`: {e}", n.name))?;
            Ok(LockEntry { source: n.source.clone(), rev: rev.clone(), hash: format!("git-tree:{tree}"), dependencies: deps })
        }
        None => Ok(LockEntry { source: n.source.clone(), rev: String::new(), hash: dir_hash(root)?, dependencies: deps }),
    }
}

/// The full graph of the project at `root`, dependencies first (ties by name), resolved under `policy` against `old`.
pub fn plan(root: &Path, old: &BTreeMap<String, LockEntry>, policy: Policy) -> Result<Lock, String> {
    let mut pins = old.clone();
    let mut dirty = false;
    let mut nodes: BTreeMap<String, (DepNode, Vec<String>)> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    fn visit(root: &Path, dir: &Path, pins: &mut BTreeMap<String, LockEntry>, policy: Policy, dirty: &mut bool, nodes: &mut BTreeMap<String, (DepNode, Vec<String>)>, order: &mut Vec<String>, stack: &mut Vec<String>) -> Result<Vec<String>, String> {
        let mut direct = graph::resolve_in(root, dir, pins, policy, dirty)?;
        direct.sort_by(|a, b| a.name.cmp(&b.name));
        let mut names = Vec::new();
        for n in direct {
            if n.kind == DepKind::Rust && n.root.is_none() {
                continue; // a registry (Cargo) dependency: Cargo.lock owns it
            }
            if stack.contains(&n.name) {
                return Err(format!("dependency cycle: {} -> {}", stack.join(" -> "), n.name));
            }
            names.push(n.name.clone());
            if let Some((seen, _)) = nodes.get(&n.name) {
                if seen.source != n.source || seen.rev != n.rev {
                    return Err(format!("dependency `{}` is required from two sources: {} and {}", n.name, seen.source, n.source));
                }
                continue;
            }
            let child_dir = n.root.clone();
            let name = n.name.clone();
            let kind = n.kind.clone();
            nodes.insert(name.clone(), (n, Vec::new()));
            let deps = match (kind, child_dir) {
                (DepKind::Windjammer, Some(d)) => {
                    stack.push(name.clone());
                    let r = visit(root, &d, pins, policy, dirty, nodes, order, stack);
                    stack.pop();
                    r?
                }
                _ => Vec::new(),
            };
            if let Some(slot) = nodes.get_mut(&name) {
                slot.1 = deps;
            }
            order.push(name);
        }
        Ok(names)
    }
    visit(root, root, &mut pins, policy, &mut dirty, &mut nodes, &mut order, &mut Vec::new())?;
    let mut lock = Lock::default();
    let mut seen = BTreeSet::new();
    for name in order {
        if !seen.insert(name.clone()) {
            continue;
        }
        let (n, deps) = &nodes[&name];
        lock.packages.push((name.clone(), entry_of(n, deps.clone())?));
    }
    Ok(lock)
}

/// `wj lock update`: re-resolve the whole graph and write `wj.lock`. Returns the file text.
pub fn update(root: &Path) -> Result<String, String> {
    let old = read(root);
    let lock = plan(root, &old, Policy::Refresh)?;
    write(root, &lock)
}

/// Write the lock for the graph as it stands, keeping every recorded commit (used when a git dependency is first pinned).
pub fn sync(root: &Path) -> Result<(), String> {
    let old = read(root);
    let lock = plan(root, &old, Policy::Follow)?;
    write(root, &lock).map(|_| ())
}

fn write(root: &Path, lock: &Lock) -> Result<String, String> {
    let text = render(lock);
    if lock.packages.is_empty() && !root.join(LOCKFILE).exists() {
        return Ok(text);
    }
    std::fs::write(root.join(LOCKFILE), &text).map_err(|e| e.to_string())?;
    Ok(text)
}

/// What differs between the recorded lock and the graph as the manifests resolve it now.
pub struct Drift {
    /// Always an error: a revision, source or tree moved, a dependency was added or removed.
    pub errors: Vec<String>,
    /// Path dependency files changed since the lock: an error under `--locked`.
    pub path_changes: Vec<String>,
}

pub fn diff(root: &Path) -> Result<Drift, String> {
    let recorded = read_lock(root);
    let old: BTreeMap<String, LockEntry> = recorded.packages.iter().cloned().collect();
    let now = plan(root, &old, Policy::Follow)?;
    let mut d = Drift { errors: Vec::new(), path_changes: Vec::new() };
    let fix = "run `wj lock update`";
    for (name, e) in &now.packages {
        match old.get(name) {
            None => d.errors.push(format!("dependency `{name}` ({}) is not in {LOCKFILE}; {fix}", e.source)),
            Some(l) => {
                if l.source != e.source {
                    d.errors.push(format!("dependency `{name}`: wj.toml says {} but {LOCKFILE} records {}; {fix}", e.source, l.source));
                } else if l.rev != e.rev {
                    d.errors.push(format!("dependency `{name}`: resolved to revision {} but {LOCKFILE} records {}; {fix}", e.rev, l.rev));
                } else if l.hash.is_empty() {
                    d.errors.push(format!("dependency `{name}` has no content hash in {LOCKFILE} (a version 1 lock); {fix}"));
                } else if l.hash != e.hash {
                    if e.rev.is_empty() {
                        d.path_changes.push(format!("dependency `{name}` ({}) changed since {LOCKFILE} was written ({} -> {}); {fix}", e.source, short(&l.hash), short(&e.hash)));
                    } else {
                        d.errors.push(format!("dependency `{name}`: the tree of revision {} is {} but {LOCKFILE} records {}; the upstream history was rewritten", e.rev, short(&e.hash), short(&l.hash)));
                    }
                }
                if l.dependencies != e.dependencies {
                    d.errors.push(format!("dependency `{name}`: its dependencies are now [{}] but {LOCKFILE} records [{}]; {fix}", e.dependencies.join(", "), l.dependencies.join(", ")));
                }
            }
        }
    }
    for (name, _) in &recorded.packages {
        if !now.packages.iter().any(|(n, _)| n == name) {
            d.errors.push(format!("{LOCKFILE} lists `{name}`, which no manifest depends on any more; {fix}"));
        }
    }
    let ordered: Vec<&String> = recorded.packages.iter().map(|(n, _)| n).collect();
    let want: Vec<&String> = now.packages.iter().map(|(n, _)| n).collect();
    if d.errors.is_empty() && ordered != want {
        d.errors.push(format!("{LOCKFILE} lists packages in a different order than their dependencies require; {fix}"));
    }
    Ok(d)
}

fn short(h: &str) -> String {
    let (k, v) = h.split_once(':').unwrap_or(("", h));
    format!("{k}:{}", &v[..v.len().min(12)])
}

/// What `wj build` does before generating code. No lock file: nothing (a project without dependencies has none; one with
/// git dependencies gets one when they are first resolved). With one: drift is an error; path dependency changes are a
/// warning, or an error with `strict` (`wj build --locked`). A strict check with no lock file is an error too.
pub fn enforce(root: &Path, strict: bool) -> Result<Vec<String>, String> {
    let has_manifest = root.join("wj.toml").is_file();
    if !has_manifest {
        return Ok(Vec::new());
    }
    if !root.join(LOCKFILE).is_file() {
        return if strict { Err(format!("--locked needs a {LOCKFILE}; run `wj lock update` and commit it")) } else { Ok(Vec::new()) };
    }
    let d = diff(root)?;
    let mut errors = d.errors;
    let mut warnings = Vec::new();
    if strict {
        errors.extend(d.path_changes);
    } else {
        warnings = d.path_changes;
    }
    if errors.is_empty() {
        Ok(warnings)
    } else {
        Err(errors.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_git_failure_inside_a_work_tree_is_an_error_not_a_fallback() {
        let d = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .current_dir(d.path())
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success())
        };
        std::fs::create_dir_all(d.path().join("dep/src")).unwrap();
        std::fs::write(d.path().join("dep/src/lib.wj"), "x\n").unwrap();
        run(&["init", "-q"]);
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);
        let err = dir_hash_with_git(&d.path().join("dep"), "wj-no-such-git-program").unwrap_err();
        assert!(err.contains("failed to run"), "{err}");
        assert!(dir_hash_with_git(&d.path().join("dep"), "git").is_ok());
    }

    #[test]
    fn without_a_git_ancestor_the_walk_needs_no_git() {
        let d = tempfile::tempdir().unwrap();
        if inside_git_work_tree(d.path()) {
            return; // TMPDIR inside a checkout: this case cannot be set up here
        }
        std::fs::create_dir_all(d.path().join("p/src")).unwrap();
        std::fs::write(d.path().join("p/src/lib.wj"), "x\n").unwrap();
        assert!(dir_hash_with_git(&d.path().join("p"), "wj-no-such-git-program").is_ok());
    }

    #[test]
    fn every_repository_variable_git_knows_is_dropped() {
        let Ok(o) = std::process::Command::new("git")
            .args(["rev-parse", "--local-env-vars"])
            .output()
        else {
            return;
        };
        let listed = String::from_utf8_lossy(&o.stdout).to_string();
        let missing: Vec<&str> = listed
            .lines()
            .filter(|v| !REPOSITORY_VARS.contains(v))
            .collect();
        assert!(
            missing.is_empty(),
            "git names repository variables the lock hash keeps: {missing:?}"
        );
        let c = git_cmd(Path::new("."), "git");
        let dropped = c.get_envs().filter(|(_, v)| v.is_none()).count();
        assert_eq!(dropped, REPOSITORY_VARS.len());
    }

    #[test]
    fn the_walk_digests_a_file_as_git_does() {
        let d = tempfile::tempdir().unwrap();
        for (i, bytes) in [&b""[..], &b"x\n"[..], &b"a\r\nb\0c\xff"[..]]
            .iter()
            .enumerate()
        {
            let f = d.path().join(format!("f{i}"));
            std::fs::write(&f, bytes).unwrap();
            let o = std::process::Command::new("git")
                .args(["hash-object", "--no-filters"])
                .arg(&f)
                .output()
                .unwrap();
            assert!(o.status.success());
            assert_eq!(
                git_blob_id(bytes),
                String::from_utf8_lossy(&o.stdout).trim(),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn c_quote_survives_newlines_quotes_and_high_bytes() {
        assert_eq!(
            c_quote(b"a\"b\\c\nd\xff"),
            b"\"a\\\"b\\\\c\\012d\\377\"".to_vec()
        );
    }
}
