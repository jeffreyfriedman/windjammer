//! Windjammer dependencies loaded as source: the project's `wj.toml` graph (`package::graph::package_graph`, the
//! same resolution the compiled build generates its crates from), each library mounted as a top-level crate module.
//! A call into a module that the calling package's own `wj.toml` does not declare is refused at load, naming the
//! dependency chain.

use super::error::{ErrorKind, RuntimeError, Span};
use super::project::{parse_files, LoadedFile};
use crate::module_system::sources::{program_sources, SourceFile};
use crate::package::graph::{self, DepKind, DepNode};
use crate::package::{entry, Entry};
use crate::resolve::{Reason, Res, ResolvedProgram};
use std::path::{Path, PathBuf};

/// Dependencies of the project that contains `entry`.
#[derive(Default)]
pub struct Dependencies {
    /// `(crate name, files)` for every Windjammer dependency, loaded as source.
    pub windjammer: Vec<(String, Vec<LoadedFile>)>,
    /// Crate names of Rust dependencies (bridged per ADR-0023, never interpreted).
    pub rust: Vec<String>,
    /// Which package declares what, for naming a module no manifest declares.
    pub packages: Packages,
}

/// The packages of the graph: the project first, then every Windjammer package it reaches.
#[derive(Default)]
pub struct Packages {
    list: Vec<Package>,
    /// Crates the project declares only under `[dev-dependencies]`, when the entry does not see them: a call into
    /// one is refused as a dev-dependency (ADR-0031, "Test-only surfaces"), not as an undeclared module.
    dev_only: Vec<String>,
}

struct Package {
    /// Name in the dependency chain: the project's package name, or the name its first dependent declares it by.
    name: String,
    /// Crate names the package is mounted as (none for the project itself).
    mounted_as: Vec<String>,
    manifest: PathBuf,
    declares: Vec<DepNode>,
    /// The package that reaches it first (breadth-first from the project).
    reached_from: Option<usize>,
}

fn semantic(msg: String) -> RuntimeError {
    RuntimeError::new(ErrorKind::Semantic, msg)
}

fn canonical(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

/// `view`: a test entry also sees the project's `[dev-dependencies]` (not a dependency's); a run never does.
/// `program`: the program's own files; a dependency without a library entry contributes the modules they reach.
pub fn dependency_sources(
    entry: &Path,
    view: Entry,
    program: &[LoadedFile],
    share: Option<&super::parse_share::ParseShare>,
) -> Result<Dependencies, RuntimeError> {
    let Some(root) = crate::module_system::project::find_manifest_dir(entry) else {
        return Ok(Dependencies::default());
    };
    let g = graph::package_graph(&root, view.sees_dev_dependencies()).map_err(semantic)?;
    let mut packages = Packages::of(&root, &g);
    if !view.sees_dev_dependencies() {
        packages.dev_only = entry::dev_only_names(&root);
    }
    let mut rust: Vec<String> = Vec::new();
    for n in g.declares.iter().chain(g.steps.iter().flat_map(|s| &s.declares)).filter(|n| n.kind == DepKind::Rust) {
        if !rust.contains(&n.crate_name()) {
            rust.push(n.crate_name());
        }
    }
    let mut out: Vec<(String, Vec<LoadedFile>)> = Vec::new();
    let mut libless: Vec<(String, PathBuf)> = Vec::new();
    // (crate name, package directory) of every mount: one crate name never means two packages
    let mut mounted: Vec<(String, PathBuf)> = Vec::new();
    for (step, pkg) in g.steps.iter().zip(&packages.list[1..]) {
        let Some(src) = step.node.source_root() else { continue };
        for name in &pkg.mounted_as {
            if let Some((_, other)) = mounted.iter().find(|(n, _)| n == name) {
                return Err(RuntimeError::new(ErrorKind::Unsupported, format!(
                    "dependency `{name}` names two packages, {} and {}: the interpreter mounts one package per crate name; give one of them another name in its dependent's wj.toml",
                    other.display(),
                    step.dir.display()
                )));
            }
            mounted.push((name.clone(), step.dir.clone()));
            let Some(lib) = step.node.lib_entry() else {
                // no library entry (a hybrid package whose Rust `lib.rs` mounts the generated modules): its program
                // is the modules the code that uses it reaches, as the compiled build compiles what `lib.rs` declares
                libless.push((name.clone(), src.clone()));
                continue;
            };
            let files = program_sources(&src, &lib).map_err(|e| semantic(format!("dependency `{}`: {}", step.node.name, e)))?;
            out.push((name.clone(), parse_files(&files, share)?));
        }
    }
    let reached = reached_in_libless(&libless, program, &out, share)?;
    out.extend(reached);
    Ok(Dependencies { windjammer: out, rust, packages })
}

impl Packages {
    /// `g.steps[i]` is `list[i + 1]`; `list[0]` is the project at `root`.
    fn of(root: &Path, g: &graph::PackageGraph) -> Packages {
        let project = crate::module_system::project::own_lib_name(root)
            .unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        let mut list = vec![Package { name: project, mounted_as: Vec::new(), manifest: root.join("wj.toml"), declares: g.declares.clone(), reached_from: None }];
        for s in &g.steps {
            let manifest = s.node.root.clone().unwrap_or_else(|| s.dir.clone()).join("wj.toml");
            list.push(Package { name: s.node.name.clone(), mounted_as: Vec::new(), manifest, declares: s.declares.clone(), reached_from: None });
        }
        // every crate name a dependent declares the package by (two dependents may name one package differently)
        let index_of = |dir: &Path| g.steps.iter().position(|s| s.dir == dir).map(|i| i + 1);
        let declared: Vec<(usize, Vec<DepNode>)> = list.iter().enumerate().map(|(i, p)| (i, p.declares.clone())).collect();
        for (_, decl) in &declared {
            for n in decl.iter().filter(|n| n.kind == DepKind::Windjammer) {
                let Some(i) = n.root.as_deref().map(canonical).and_then(|d| index_of(&d)) else { continue };
                if !list[i].mounted_as.contains(&n.crate_name()) {
                    list[i].mounted_as.push(n.crate_name());
                }
            }
        }
        // breadth-first from the project, so each chain is a shortest one
        let mut queue = std::collections::VecDeque::from([0usize]);
        let mut seen = vec![false; list.len()];
        seen[0] = true;
        while let Some(p) = queue.pop_front() {
            let deps: Vec<&PathBuf> = if p == 0 { g.depends_on.iter().collect() } else { g.steps[p - 1].depends_on.iter().collect() };
            for d in deps {
                if let Some(i) = index_of(d).filter(|i| !seen[*i]) {
                    seen[i] = true;
                    list[i].reached_from = Some(p);
                    queue.push_back(i);
                }
            }
        }
        Packages { list, dev_only: Vec::new() }
    }

    /// The package whose files sit under the crate module `head` (the project when no dependency is mounted as it).
    fn containing(&self, crate_module: &str) -> usize {
        self.list.iter().position(|p| p.mounted_as.iter().any(|m| m == crate_module)).unwrap_or(0)
    }

    /// `app -> dep-a -> dep-b`
    fn chain(&self, mut i: usize) -> String {
        let mut names = vec![self.list[i].name.clone()];
        while let Some(p) = self.list[i].reached_from {
            names.push(self.list[p].name.clone());
            i = p;
        }
        names.reverse();
        names.join(" -> ")
    }

    /// Does the package `pkg` provide the module root `head` to its own code? Its compiled crate links exactly what
    /// its own `wj.toml` declares, so this is decided from that package's declarations alone: the language roots,
    /// the crate names it declares (Windjammer and Rust), its own crate names (`project_crates` for the project),
    /// and the interpreter's std modules (`std_module`). A module another package declares is not visible here.
    fn provides(&self, pkg: usize, head: &str, project_crates: &[&str], std_module: &dyn Fn(&str) -> bool) -> bool {
        let p = &self.list[pkg];
        matches!(head, "std" | "core" | "alloc" | "crate" | "self" | "super")
            || p.declares.iter().any(|n| n.crate_name() == head)
            || p.mounted_as.iter().any(|m| m == head)
            || (pkg == 0 && project_crates.contains(&head))
            || std_module(head)
    }

    /// Refuse a call whose path starts at a module the calling package does not provide ([`Self::provides`]). The
    /// compiled build fails to link such a call, so the interpreter refuses the program before it runs, naming the
    /// package that makes the call, its dependency chain and the manifest that would declare the module.
    pub(crate) fn check_calls(&self, resolved: &ResolvedProgram<'_>, project_crates: &[&str], std_module: &dyn Fn(&str) -> bool) -> Result<(), RuntimeError> {
        if self.list.is_empty() {
            return Ok(()); // no manifest: nothing declares anything
        }
        for call in &resolved.calls {
            let Res::Unresolved(Reason::External(path)) = &call.res else { continue };
            // `use std::http::*` makes every bare name look external; intrinsics (`println`...) are not module members
            if !call.callee.contains("::") && super::intrinsics::Intrinsic::from_call_name(&call.callee).is_some() {
                continue;
            }
            // `Self::f` in an impl for a type the program does not declare (`impl T for i64`): the path is that type
            if call.callee.split("::").next() == Some("Self") {
                continue;
            }
            let head = path.split("::").next().unwrap_or("");
            // `path` is the whole callee when its head names nothing in scope (`dep_b::scale`), or what a `use`
            // binds the head to (`std::fs` for `fs::read` after `use std::fs`), which the rest of the callee follows
            let full = match call.callee.split_once("::") {
                Some((_, rest)) if *path != call.callee => format!("{path}::{rest}"),
                _ => path.clone(),
            };
            let module = resolved.collected.module_path_of(call.module);
            let pkg = self.containing(module.split("::").next().unwrap_or(""));
            let p = &self.list[pkg];
            // a declared path dependency whose directory is not there
            let missing_dir = p.declares.iter().find(|n| n.crate_name() == head && n.source.starts_with("path+") && n.root.as_ref().is_some_and(|r| !r.exists()));
            if missing_dir.is_none() && self.provides(pkg, head, project_crates, std_module) {
                continue;
            }
            let span = call.location.as_ref().map(|l| Span { file: l.file.to_string_lossy().to_string(), line: l.line, column: l.column });
            if pkg == 0 && missing_dir.is_none() && self.dev_only.iter().any(|d| d == head) {
                let mut e = semantic(format!("`{}` calls `{full}`: {}", p.name, entry::dev_dependency_message(head, &p.manifest)));
                e.span = span;
                return Err(e);
            }
            let why = match missing_dir {
                Some(n) => format!(
                    "{} declares `{}` with path `{}`, which resolves to {} (relative to that wj.toml) and does not exist",
                    p.manifest.display(),
                    n.name,
                    n.source.trim_start_matches("path+"),
                    n.root.as_ref().map(|r| r.display().to_string()).unwrap_or_default()
                ),
                None => format!("{} does not declare it: add it under [dependencies]", p.manifest.display()),
            };
            let mut e = semantic(format!("module `{head}` not resolved: `{}` calls `{full}` (dependency chain: {}); {why}", p.name, self.chain(pkg)));
            e.span = span;
            return Err(e);
        }
        Ok(())
    }
}

/// The modules of the library-less dependencies `libless` (`(crate name, source root)`) that the program, the other
/// dependencies and the modules reached so far name through `use` / `mod` (`script_modules::referenced_modules`).
/// A file nothing names is not loaded, so a stray file in a dependency cannot break the program.
fn reached_in_libless(
    libless: &[(String, std::path::PathBuf)],
    program: &[LoadedFile],
    loaded: &[(String, Vec<LoadedFile>)],
    share: Option<&super::parse_share::ParseShare>,
) -> Result<Vec<(String, Vec<LoadedFile>)>, RuntimeError> {
    use crate::module_system::script_modules::{module_file, referenced_modules};
    use std::collections::HashSet;
    let mut files: Vec<Vec<LoadedFile>> = libless.iter().map(|_| Vec::new()).collect();
    if libless.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen: Vec<HashSet<Vec<String>>> = libless.iter().map(|_| HashSet::new()).collect();
    let mut wanted: Vec<(usize, Vec<String>)> = Vec::new();
    // `within`: the dependency the file belongs to (its paths may also be its own modules)
    let scan = |items: &[crate::parser::Item<'_>], base: &[String], within: Option<usize>, wanted: &mut Vec<(usize, Vec<String>)>| {
        let mut refs = Vec::new();
        referenced_modules(items, base, &mut refs);
        for p in refs {
            if let Some(i) = p.first().and_then(|h| libless.iter().position(|(n, _)| n == h)) {
                wanted.push((i, p[1..].to_vec()));
            }
            if let Some(i) = within {
                wanted.push((i, p));
            }
        }
    };
    for f in program.iter().chain(loaded.iter().flat_map(|(_, fs)| fs)) {
        scan(&f.program.items, &f.module_path, None, &mut wanted);
    }
    while let Some((i, path)) = wanted.pop() {
        let (name, src) = &libless[i];
        for k in 1..=path.len() {
            let prefix = path[..k].to_vec();
            if seen[i].contains(&prefix) {
                continue;
            }
            let Some(file) = module_file(src, &prefix) else {
                if src.join(prefix.join("/")).is_dir() {
                    continue; // a directory module without mod.wj: keep walking
                }
                break;
            };
            seen[i].insert(prefix.clone());
            if crate::test_module_gate::is_test_source_path(file.strip_prefix(src).unwrap_or(&file)) {
                break;
            }
            let source = SourceFile { module_path: prefix.clone(), file };
            let mut parsed = parse_files(std::slice::from_ref(&source), share)
                .map_err(|mut e| {
                    e.message = format!("dependency `{name}`: {}", e.message);
                    e
                })?;
            if let Some(f) = parsed.pop() {
                scan(&f.program.items, &prefix, Some(i), &mut wanted);
                files[i].push(f);
            }
        }
    }
    Ok(libless.iter().zip(files).map(|((n, _), fs)| (n.clone(), fs)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn dependencies_of_dependencies_are_mounted_once() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "app/wj.toml", "[package]\nname = \"app\"\n\n[dependencies]\nwj_a = { path = \"../a/build\" }\nwj_b = { path = \"../b\" }\n");
        write(r, "app/src/main.wj", "fn main() {}\n");
        write(r, "a/wj.toml", "[package]\nname = \"a\"\n\n[lib]\n\n[dependencies]\nwj_b = { path = \"../b/build\" }\n");
        write(r, "a/src/lib.wj", "pub fn f() -> int { wj_b::g() }\n");
        write(r, "a/build/Cargo.toml", "[package]\nname = \"a\"\n");
        write(r, "b/wj.toml", "[package]\nname = \"b\"\n\n[lib]\n");
        write(r, "b/src/lib.wj", "pub fn g() -> int { 1 }\n");
        let deps = dependency_sources(&r.join("app/src/main.wj"), Entry::Run, &[], None).unwrap();
        let mut names: Vec<&str> = deps.windjammer.iter().map(|(n, _)| n.as_str()).collect();
        names.sort();
        assert_eq!(names, ["wj_a", "wj_b"]);
        assert!(deps.rust.is_empty());
    }
}
