//! Rust crate dependencies and their signature surfaces (ADR-0026).
//!
//! A Rust crate is a `[dependencies]` entry of `wj.toml` that is not a Windjammer package (same rule as
//! [`super::graph`]: registry entries, and `path` entries without `wj.toml`/`lib.wj`). Its surface is
//! `rust/<crate>.wji` next to `wj.toml`: body-less `fn` declarations typed in Windjammer types, with the
//! ADR-0021 effect decorators. The `.wji` extension keeps it out of the module walker: an interface is
//! not a module of the program.
//!
//! A `[dev-dependencies]` Rust crate gets a surface exactly as a `[dependencies]` one does, but only for an entry that
//! sees dev-dependencies (`super::Entry`, ADR-0031, "Test-only surfaces"): `load(dir, Entry::Run)` leaves it out and lists it
//! in [`RustCrates::dev`], so a run or build can name it in an error and never serves it.
//!
//! A surface may name a type of another surfaced crate of the same set with a named import at its top,
//! `use probe::{Device}` (or `use probe::Device`, `as` honored): the crate host keeps one handle table per crate set,
//! so a `probe::Device` one crate returns is the value another crate's methods take. Named imports only, of a type
//! the other surface declares; a `[dependencies]` surface never names a dev-dependency's type.
//!
//! This module only loads and validates; the checker (`check::rust_calls`), the build (`compiler`, which
//! turns a surface into crate metadata) and the effect pass consume [`RustCrates`].

use super::Entry;
use crate::parser::ast::core::{FunctionDecl, Item, Program};
use std::path::{Path, PathBuf};

/// Directory (next to `wj.toml`) that holds the surfaces.
pub const SURFACE_DIR: &str = "rust";
/// Extension of a surface file.
pub const SURFACE_EXT: &str = "wji";

/// A problem in a surface file (reported as `WJ0050` at `line`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceProblem {
    pub line: usize,
    pub message: String,
}

/// `use other::{Type}` at the top of a surface: the local name `name` stands for `krate::ty`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceImport {
    pub name: String,
    pub krate: String,
    pub ty: String,
    pub line: usize,
}

impl SurfaceImport {
    /// `krate::ty`, the handle type the crate host and the interpreter name the value by.
    pub fn qualified(&self) -> String {
        format!("{}::{}", self.krate, self.ty)
    }
}

/// One crate's declared surface.
pub struct Surface {
    /// Crate name as a path names it (`-` written `_`).
    pub crate_name: String,
    pub path: PathBuf,
    pub text: String,
    pub fns: Vec<&'static FunctionDecl<'static>>,
    /// Opaque crate types (`pub struct Regex {}`: no fields; values live in the crate, ADR-0031 handles).
    pub types: Vec<String>,
    /// Methods and associated functions of those types (`impl Regex { pub fn new(..) -> .. }`): `(type, decl)`.
    pub methods: Vec<(String, &'static FunctionDecl<'static>)>,
    /// Types of other surfaced crates this surface names (`use probe::{Device}`), validated by [`load`].
    pub imports: Vec<SurfaceImport>,
    pub problems: Vec<SurfaceProblem>,
    /// The generator's header when the file was generated (cached or `--write` copy).
    pub generated: Option<super::rust_surface_gen::Header>,
    /// Functions the generator listed as skipped, with the reason.
    pub skipped: Vec<(String, String)>,
}

impl Surface {
    /// A free function (`levenshtein`) or a method of an opaque type (`Regex::new`).
    pub fn get(&self, name: &str) -> Option<&'static FunctionDecl<'static>> {
        match name.split_once("::") {
            Some((ty, m)) => self.methods.iter().find(|(t, f)| t == ty && f.name == m).map(|(_, f)| *f),
            None => self.fns.iter().copied().find(|f| f.name == name),
        }
    }

    /// `(local name, krate::Type)` of every imported type, for mapping type names to handles.
    pub fn imported_types(&self) -> Vec<(String, String)> {
        self.imports.iter().map(|i| (i.name.clone(), i.qualified())).collect()
    }
}

/// The project's Rust crate dependencies and the surfaces that exist for them.
#[derive(Default)]
pub struct RustCrates {
    /// Every Rust crate dependency (path spelling, `-` written `_`), sorted.
    pub names: Vec<String>,
    /// The `path` crates among `names` that `wj build` generated (`project_paths::generated_by_wj`). They are still Rust
    /// crates (calls carry `ffi(<crate>)`); only the signature-surface shape check treats them differently: the
    /// compiler wrote their signatures, so a function the generator cannot map is not a missing declaration.
    pub generated: Vec<String>,
    /// Rust crates the project declares only under `[dev-dependencies]`, sorted. In `names` (with their surfaces) only
    /// when the view's entry sees dev-dependencies; recorded either way, so a run can say why a call is refused.
    pub dev: Vec<String>,
    pub surfaces: Vec<Surface>,
    /// The `wj.toml` the crates come from (empty without a manifest).
    pub manifest: PathBuf,
}

impl RustCrates {
    pub fn surface(&self, crate_name: &str) -> Option<&Surface> {
        self.surfaces.iter().find(|s| s.crate_name == crate_name)
    }

    pub(crate) fn is_generated(&self, name: &str) -> bool {
        self.generated.iter().any(|n| n == name)
    }

    pub(crate) fn is_rust_crate(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    /// Is `name` a Rust crate the project declares only under `[dev-dependencies]`?
    pub fn is_dev_only(&self, name: &str) -> bool {
        self.dev.iter().any(|n| n == name)
    }

    /// The crates whose surfaces `crates` need: each of them, and every crate a selected surface imports a type from
    /// (transitively), so a host that serves `probe_testing` also serves the methods of the `probe::Device` it returns.
    pub fn with_imported(&self, crates: &[String]) -> Vec<String> {
        let mut out: Vec<String> = crates.to_vec();
        let mut i = 0;
        while i < out.len() {
            if let Some(s) = self.surface(&out[i]) {
                for imp in &s.imports {
                    if !out.contains(&imp.krate) {
                        out.push(imp.krate.clone());
                    }
                }
            }
            i += 1;
        }
        out.sort();
        out
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// The surface file of `crate_name` in the project at `manifest_dir`.
pub fn surface_path(manifest_dir: &Path, crate_name: &str) -> PathBuf {
    manifest_dir.join(SURFACE_DIR).join(format!("{crate_name}.{SURFACE_EXT}"))
}

/// Every surface file in the project at `manifest_dir`, hand-written and cached, plus the lock files their
/// staleness is judged against (inputs of `wj check`'s result cache), sorted.
pub fn surface_files(manifest_dir: &Path) -> Vec<PathBuf> {
    let is_surface = |p: &PathBuf| p.extension().is_some_and(|e| e == SURFACE_EXT);
    let mut v: Vec<PathBuf> = std::fs::read_dir(manifest_dir.join(SURFACE_DIR)).map(|rd| rd.flatten().map(|e| e.path()).filter(is_surface).collect()).unwrap_or_default();
    let cache = manifest_dir.join(".wj-cache").join(super::rust_surface_gen::cache::CACHE_SUBDIR);
    if let Ok(rd) = std::fs::read_dir(cache) {
        v.extend(rd.flatten().map(|e| e.path().join("surface.wji")).filter(|p| p.is_file()));
    }
    if !v.is_empty() {
        v.extend(super::rust_surface_gen::locate::lock_files(manifest_dir, None));
    }
    v.sort();
    v
}

/// Rust crates of the project whose `wj.toml` is in `manifest_dir`, with their surfaces, as `entry` sees them:
/// `[dependencies]` always, `[dev-dependencies]` only when [`Entry::sees_dev_dependencies`].
/// No manifest, or one that does not parse: empty (the manifest's own errors are reported elsewhere).
pub fn load(manifest_dir: &Path, entry: Entry) -> RustCrates {
    let Ok(text) = std::fs::read_to_string(manifest_dir.join("wj.toml")) else { return RustCrates::default() };
    let Ok(doc) = text.parse::<toml::Value>() else { return RustCrates::default() };
    let mut names: Vec<String> = Vec::new();
    let mut generated: Vec<String> = Vec::new();
    let mut dev: Vec<String> = Vec::new();
    let table = |t: &str| doc.get(t).and_then(|d| d.as_table());
    let declared: Vec<String> = table("dependencies").map(|t| t.keys().map(|k| k.replace('-', "_")).collect()).unwrap_or_default();
    for (is_dev, deps) in [(false, table("dependencies")), (true, table("dev-dependencies"))] {
        let Some(deps) = deps else { continue };
        for (name, spec) in deps {
            let key = name.replace('-', "_");
            // a hand-written surface marks a crate as Rust, unless the entry is a Windjammer package
            let has_surface = surface_path(manifest_dir, &key).is_file() && !is_windjammer_path(manifest_dir, spec);
            if !(has_surface || is_rust_dependency(manifest_dir, spec)) || (is_dev && declared.contains(&key)) {
                continue;
            }
            if is_dev {
                dev.push(key.clone());
                if !entry.sees_dev_dependencies() {
                    continue;
                }
            }
            if is_generated_path_dep(manifest_dir, spec) {
                generated.push(key.clone());
            }
            names.push(key);
        }
    }
    names.sort();
    names.dedup();
    dev.sort();
    dev.dedup();
    // precedence: a hand-written `rust/<crate>.wji` is source and wins over the generated cache copy
    let surfaces = names
        .iter()
        .filter_map(|n| {
            let hand = surface_path(manifest_dir, n);
            let path = if hand.is_file() { hand } else { super::rust_surface_gen::cache::surface_path(manifest_dir, n) };
            let text = std::fs::read_to_string(&path).ok()?;
            Some(parse_surface(n, path, text))
        })
        .collect();
    let mut surfaces: Vec<Surface> = surfaces;
    check_imports(&mut surfaces, &dev);
    generated.sort();
    generated.dedup();
    RustCrates { names, generated, dev, surfaces, manifest: manifest_dir.join("wj.toml") }
}

/// Every surface import names a type another surface of the set declares; a `[dependencies]` surface never names a
/// dev-dependency's type (it would not exist for a run). Problems are reported on the importing surface.
fn check_imports(surfaces: &mut [Surface], dev: &[String]) {
    let declared: Vec<(String, Vec<String>)> = surfaces.iter().map(|s| (s.crate_name.clone(), s.types.clone())).collect();
    for s in surfaces.iter_mut() {
        let importer_is_dev = dev.contains(&s.crate_name);
        let mut found = Vec::new();
        for i in &s.imports {
            let at = |message: String| SurfaceProblem { line: i.line, message };
            let shown = format!("use {}::{{{}}}", i.krate, i.ty);
            let problem = if i.krate == s.crate_name {
                Some(at(format!("`{shown}`: a surface names its own types directly, without an import")))
            } else if dev.contains(&i.krate) && !importer_is_dev {
                Some(at(format!(
                    "`{shown}`: `{}` is a dev-dependency, so a [dependencies] crate's surface cannot name its types (a run or build never loads it)",
                    i.krate
                )))
            } else if s.types.contains(&i.name) {
                Some(at(format!("`{shown}`: `{}` is also declared in this surface", i.name)))
            } else {
                match declared.iter().find(|(c, _)| *c == i.krate) {
                    None => Some(at(format!(
                        "`{shown}`: `{}` is not a surfaced Rust crate of this project (declare it in wj.toml with a surface in rust/{}.wji)",
                        i.krate, i.krate
                    ))),
                    Some((_, types)) if !types.contains(&i.ty) => {
                        Some(at(format!("`{shown}`: the surface of `{}` declares no type `{}` (`pub struct {} {{}}`)", i.krate, i.ty, i.ty)))
                    }
                    Some(_) => None,
                }
            };
            found.extend(problem);
        }
        s.problems.extend(found);
    }
}

/// The imports one `use` item of a surface makes: `use k::T`, `use k::T as U`, `use k::{T, U}`; anything else
/// (a glob, a module path, a bare crate) is a problem, since a surface imports named types only.
fn surface_use(path: &[String], alias: &Option<String>, line: usize) -> Result<Vec<SurfaceImport>, SurfaceProblem> {
    let joined = path.join("::");
    let bad = || SurfaceProblem {
        line,
        message: format!("`use {joined}`: a surface imports named types of another surfaced crate only, as `use other_crate::{{Type}}` (no globs, modules or re-exports)"),
    };
    let one = |item: &str, alias: Option<&str>, krate: &str| -> Result<SurfaceImport, SurfaceProblem> {
        let ty = item.trim();
        let name = alias.unwrap_or(ty);
        let ident = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_') && s != "*";
        if !ident(ty) || !ident(name) {
            return Err(bad());
        }
        Ok(SurfaceImport { name: name.to_string(), krate: krate.to_string(), ty: ty.to_string(), line })
    };
    match joined.split_once("::{") {
        Some((krate, rest)) if !krate.contains("::") && rest.ends_with('}') => {
            let items: Vec<&str> = rest.trim_end_matches('}').split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
            if items.is_empty() || alias.is_some() {
                return Err(bad());
            }
            items.into_iter().map(|it| one(it, None, krate)).collect()
        }
        Some(_) => Err(bad()),
        None => match joined.split_once("::") {
            Some((krate, ty)) if !ty.contains("::") => Ok(vec![one(ty, alias.as_deref(), krate)?]),
            _ => Err(bad()),
        },
    }
}

/// Registry entries are Rust crates; `path` entries are Rust unless they hold a Windjammer package, or are the
/// `build/` output of one (`super::graph::is_windjammer_path_dep`, the rule the dependency graph uses);
/// `git` and Windjammer-registry entries are not known to be Rust without fetching them.
fn is_rust_dependency(manifest_dir: &Path, spec: &toml::Value) -> bool {
    let Some(t) = spec.as_table() else { return spec.is_str() };
    if t.contains_key("git") || t.contains_key("registry") {
        return false;
    }
    match t.get("path").and_then(|p| p.as_str()) {
        Some(p) => !super::graph::is_windjammer_path_dep(&super::graph::dep_path(manifest_dir, p)),
        None => true,
    }
}

/// A `path` entry whose directory is the output of `wj build`. Consulted only to relax the surface-shape check: it
/// never removes the crate from the Rust crates, so its calls keep their `ffi(<crate>)` effect (ADR-0026 section 4).
fn is_generated_path_dep(manifest_dir: &Path, spec: &toml::Value) -> bool {
    spec.get("path").and_then(|p| p.as_str()).is_some_and(|p| crate::project_paths::generated_by_wj(&super::graph::dep_path(manifest_dir, p)))
}

fn is_windjammer_path(manifest_dir: &Path, spec: &toml::Value) -> bool {
    spec.get("path").and_then(|p| p.as_str()).is_some_and(|p| super::graph::is_windjammer_path_dep(&super::graph::dep_path(manifest_dir, p)))
}

/// Parse and validate one surface.
pub fn parse_surface(crate_name: &str, path: PathBuf, text: String) -> Surface {
    let mut problems = Vec::new();
    let mut fns = Vec::new();
    let mut types: Vec<String> = Vec::new();
    let mut methods = Vec::new();
    let mut imports: Vec<SurfaceImport> = Vec::new();
    let mut lexer = crate::lexer::Lexer::new(&text);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = crate::parser::Parser::new_with_source(tokens, path.display().to_string(), text.clone());
    match parser.parse() {
        Ok(program) => {
            let program: &'static Program<'static> = Box::leak(Box::new(program));
            for item in &program.items {
                match item {
                    Item::Function { decl, location } => {
                        let line = location.as_ref().map(|l| l.line).unwrap_or(0);
                        if !decl.body.is_empty() {
                            problems.push(SurfaceProblem {
                                line,
                                message: format!("`fn {}` has a body: a surface only declares signatures (the implementation is the Rust crate)", decl.name),
                            });
                        } else if !decl.type_params.is_empty() {
                            problems.push(SurfaceProblem {
                                line,
                                message: format!("`fn {}` is generic: declare a concrete signature (generic crate APIs are not supported, ADR-0026)", decl.name),
                            });
                        } else {
                            fns.push(decl);
                        }
                    }
                    Item::Use { path, alias, location, .. } => match surface_use(path, alias, location.as_ref().map(|l| l.line).unwrap_or(0)) {
                        Ok(found) => imports.extend(found),
                        Err(p) => problems.push(p),
                    },
                    Item::Struct { decl, location } if decl.fields.is_empty() && decl.tuple_fields.is_none() && decl.type_params.is_empty() => {
                        let _ = location;
                        types.push(decl.name.clone());
                    }
                    Item::Struct { decl, location } => problems.push(SurfaceProblem {
                        line: location.as_ref().map(|l| l.line).unwrap_or(0),
                        message: format!("`struct {}` has fields or type parameters: a surface declares an opaque crate type as `pub struct {} {{}}` (ADR-0031)", decl.name, decl.name),
                    }),
                    Item::Impl { block, location } if block.trait_name.is_none() && block.type_params.is_empty() => {
                        let line = location.as_ref().map(|l| l.line).unwrap_or(0);
                        for f in &block.functions {
                            if !f.body.is_empty() || !f.type_params.is_empty() {
                                problems.push(SurfaceProblem {
                                    line,
                                    message: format!("`{}::{}` has a body or is generic: a surface only declares concrete signatures", block.type_name, f.name),
                                });
                            } else {
                                methods.push((block.type_name.clone(), f));
                            }
                        }
                    }
                    _ => problems.push(SurfaceProblem {
                        line: 0,
                        message: "a surface may only contain `fn` declarations, opaque types (`pub struct T {}`), their `impl` blocks and `use other_crate::{Type}` imports (ADR-0026, ADR-0031)".to_string(),
                    }),
                }
            }
        }
        Err(e) => problems.push(SurfaceProblem { line: 0, message: format!("cannot parse the surface: {e}") }),
    }
    let generated = super::rust_surface_gen::header(&text);
    let skipped = if generated.is_some() { super::rust_surface_gen::skipped_in(&text) } else { Vec::new() };
    for (t, f) in &methods {
        if !types.contains(t) {
            problems.push(SurfaceProblem { line: 0, message: format!("`impl {t}` for `{t}::{}`: declare the type first (`pub struct {t} {{}}`)", f.name) });
        }
    }
    let mut seen: Vec<&str> = Vec::new();
    for i in &imports {
        if seen.contains(&i.name.as_str()) {
            problems.push(SurfaceProblem { line: i.line, message: format!("`{}` is imported twice", i.name) });
        }
        seen.push(&i.name);
    }
    Surface { crate_name: crate_name.to_string(), path, text, fns, types, methods, imports, problems, generated, skipped }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surface(text: &str) -> Surface {
        parse_surface("demo", PathBuf::from("rust/demo.wji"), text.to_string())
    }

    #[test]
    fn declarations_are_collected() {
        let s = surface("@pure\npub fn f(a: string) -> usize\npub fn g()\n");
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        assert_eq!(s.fns.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["f", "g"]);
        assert_eq!(s.get("f").unwrap().parameters.len(), 1);
        assert!(s.get("h").is_none());
    }

    #[test]
    fn opaque_types_and_their_methods_are_collected() {
        let s = surface("pub struct Counter {}\n\nimpl Counter {\n    pub fn new(start: i64) -> Counter\n    pub fn bump(&mut self) -> i64\n}\n\npub fn total(c: &Counter) -> i64\n");
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        assert_eq!(s.types, ["Counter"]);
        assert!(s.get("Counter::new").is_some() && s.get("Counter::bump").is_some() && s.get("total").is_some());
        assert!(s.get("Counter::nope").is_none() && s.get("bump").is_none());
        let bad = surface("pub struct P {\n    x: int,\n}\nimpl Q {\n    pub fn f()\n}\n");
        assert_eq!(bad.problems.len(), 2, "{:?}", bad.problems);
    }

    #[test]
    fn bodies_and_generics_are_rejected() {
        let s = surface("pub fn f() -> int {\n    1\n}\npub fn g<T>(x: T)\n");
        assert_eq!(s.problems.len(), 2, "{:?}", s.problems);
        assert!(s.problems[0].message.contains("has a body"));
        assert!(s.problems[1].message.contains("generic"));
        assert!(s.fns.is_empty());
    }

    #[test]
    fn manifest_classification() {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("wjpkg")).unwrap();
        std::fs::write(root.join("wjpkg/wj.toml"), "[package]\nname = \"wjpkg\"\n").unwrap();
        std::fs::create_dir_all(root.join("rs")).unwrap();
        // `wjpkg/build` is the generated Rust of the Windjammer package: still Windjammer
        std::fs::create_dir_all(root.join("wjpkg/build/src")).unwrap();
        std::fs::write(root.join("wjpkg/build/Cargo.toml"), "[package]\nname = \"wjpkg\"\n").unwrap();
        std::fs::write(
            root.join("wj.toml"),
            "[dependencies]\nstr-sim = \"0.11\"\nhex = { version = \"0.4\" }\nwjpkg = { path = \"wjpkg\" }\nwjout = { path = \"wjpkg/build\" }\nrs = { path = \"rs\" }\nremote = { git = \"https://example.invalid/x\" }\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("rust")).unwrap();
        std::fs::write(root.join("rust/hex.wji"), "pub fn encode(s: string) -> string\n").unwrap();
        let c = load(root, Entry::Run);
        assert_eq!(c.names, ["hex", "rs", "str_sim"]);
        assert_eq!(c.surfaces.len(), 1);
        assert!(c.surface("hex").unwrap().get("encode").is_some());
        assert!(c.is_rust_crate("str_sim") && !c.is_rust_crate("wjpkg") && !c.is_rust_crate("wjout") && !c.is_rust_crate("remote"));
    }

    #[test]
    fn named_type_imports_are_collected_and_other_uses_refused() {
        let s = surface("use probe::{Device, Info}\nuse other::Queue\nuse more::Thing as T\npub fn f(d: &Device) -> Info\n");
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        let got: Vec<(String, String)> = s.imported_types();
        assert_eq!(
            got,
            [("Device", "probe::Device"), ("Info", "probe::Info"), ("Queue", "other::Queue"), ("T", "more::Thing")]
                .map(|(a, b)| (a.to_string(), b.to_string()))
        );
        for bad in ["use probe::*\n", "use probe\n", "use probe::gpu::Device\n", "use probe::{Device}\nuse probe::Device\n"] {
            let s = surface(bad);
            assert_eq!(s.problems.len(), 1, "{bad:?}: {:?}", s.problems);
        }
    }

    /// A project with `probe` under `[dependencies]` and `probe_testing` under `[dev-dependencies]`, both surfaced,
    /// `probe_testing.wji` importing `probe::Device`.
    fn dev_project(probe_surface: &str, testing_surface: &str) -> tempfile::TempDir {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("wj.toml"),
            "[package]\nname = \"app\"\n\n[dependencies]\nprobe = \"1\"\n\n[dev-dependencies]\nprobe-testing = \"1\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("rust")).unwrap();
        std::fs::write(root.join("rust/probe.wji"), probe_surface).unwrap();
        std::fs::write(root.join("rust/probe_testing.wji"), testing_surface).unwrap();
        tmp
    }

    const PROBE: &str = "pub struct Device {}\nimpl Device {\n    pub fn label(&self) -> string\n}\n";
    const TESTING: &str = "use probe::{Device}\n\npub fn open_fake(label: string) -> Device\n";

    #[test]
    fn dev_dependency_surfaces_exist_for_test_entries_only() {
        let tmp = dev_project(PROBE, TESTING);
        let run = load(tmp.path(), Entry::Run);
        assert_eq!(run.names, ["probe"]);
        assert_eq!(run.dev, ["probe_testing"]);
        assert!(run.surface("probe_testing").is_none() && run.is_dev_only("probe_testing") && !run.is_rust_crate("probe_testing"));
        let test = load(tmp.path(), Entry::Test);
        assert_eq!(test.names, ["probe", "probe_testing"]);
        assert_eq!(test.dev, ["probe_testing"]);
        let t = test.surface("probe_testing").expect("the test view surfaces the dev-dependency");
        assert!(t.problems.is_empty(), "{:?}", t.problems);
        assert_eq!(t.imported_types(), [("Device".to_string(), "probe::Device".to_string())]);
        assert_eq!(test.with_imported(&["probe_testing".to_string()]), ["probe", "probe_testing"]);
    }

    #[test]
    fn an_import_names_a_declared_type_of_a_surfaced_crate_of_the_set() {
        let missing_type = dev_project("pub struct Queue {}\n", TESTING);
        let t = load(missing_type.path(), Entry::Test);
        let p = &t.surface("probe_testing").unwrap().problems;
        assert!(p.len() == 1 && p[0].message.contains("declares no type `Device`") && p[0].line == 1, "{p:?}");
        let unknown_crate = dev_project(PROBE, "use nowhere::{Device}\npub fn open_fake(label: string) -> Device\n");
        let p = &load(unknown_crate.path(), Entry::Test).surface("probe_testing").unwrap().problems.clone();
        assert!(p.len() == 1 && p[0].message.contains("`nowhere` is not a surfaced Rust crate"), "{p:?}");
        // a [dependencies] surface naming a dev-dependency's type is refused in every view
        let backwards = dev_project("use probe_testing::{Fake}\npub fn take(f: &Fake)\n", "pub struct Fake {}\n");
        for entry in [Entry::Run, Entry::Test] {
            let p = load(backwards.path(), entry).surface("probe").unwrap().problems.clone();
            assert!(p.len() == 1 && p[0].message.contains("is a dev-dependency"), "{entry:?}: {p:?}");
        }
    }
}
