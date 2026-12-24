//! A package's own Rust half, served by the crate host (docs/design/interp-package-rust-half.md,
//! ADR-0031).
//!
//! A hybrid package (a `wj.toml` next to a `Cargo.toml` whose `lib.rs` mounts the generated code)
//! reaches hand-written Rust in two ways: `extern fn`s whose bodies live in `ffi/` (or `src/ffi/`),
//! and `crate::<module>` paths into a Rust module the Cargo `lib.rs` declares. For each such
//! package of the program (the root package and its Windjammer path dependencies) this writes a
//! small library crate, `wj_pkg_<crate>`, that mounts only those hand-written files with `#[path]`,
//! declares the externs as the compiled build does and wraps them in owned Rust functions. The host
//! depends on it and calls the wrappers and module functions like any crate function.

use crate::cargo_toml::dependency_management::toml_str;
use crate::cli::run::Output;
use crate::interpreter::crate_host::sig::{crate_fn_sig_in, CrateFnSig, Opaque, Pass};
use crate::interpreter::host_bridge::ExternSig;
use crate::package::graph::{BuildStep, DepNode, PackageGraph};
use crate::package::own_rust::{
    crate_modules_used, module_files, root_uses, rust_absolute_roots, rust_declared_mods,
    rust_mods, rust_path_roots, wj_files, wj_use_module, RootUse, RustMod,
};
use crate::package::rust_surface_gen::cfg::{self, Cfg, Env, HostTarget};
use crate::parser::{FunctionDecl, Item, Type};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One generated package crate.
pub struct PkgCrate {
    /// Cargo name and directory name under the host's `pkgs/` (`wj_pkg_<crate>`).
    pub dir_name: String,
    pub cargo_toml: String,
    pub lib_rs: String,
    /// Every Rust file the crate mounts (their contents are part of the host key).
    pub inputs: Vec<PathBuf>,
    /// Sibling Windjammer packages whose generated crate (`<dir>/gen`) the host links, because the
    /// Rust half names them.
    pub siblings: Vec<Sibling>,
}

/// One `extern fn` declaration of a package's `.wj` code.
pub struct DeclaredExtern {
    pub name: String,
    /// The crate name of the package it belongs to.
    pub krate: String,
    /// The file that declares it.
    pub file: PathBuf,
    /// Its signature, when every type can cross a C call; `None` means only a package's `ffi` can
    /// serve it.
    pub sig: Option<ExternSig>,
}

/// An `ffi/mod.rs` the compiled build wrote.
struct BuiltFfi {
    krate: String,
    mod_rs: PathBuf,
    /// The C symbols the Rust files beside it define.
    defs: BTreeSet<String>,
}

/// A sibling Windjammer package a package's Rust half names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sibling {
    /// The Cargo dependency key: the crate name the Rust writes (`key_types::Key`).
    pub key: String,
    /// The sibling's package directory (canonical).
    pub dir: PathBuf,
}

/// The Rust halves of a program's packages.
#[derive(Default)]
pub struct PkgHalves {
    pub sigs: Vec<CrateFnSig>,
    pub crates: Vec<PkgCrate>,
    /// Functions that cannot cross to the host, with the reason.
    pub skipped: Vec<String>,
    /// Manifest errors (WJ0221, a `Cargo.toml` that cannot be read, a Rust file that does not
    /// parse, an unresolved graph): the load stops.
    pub problems: Vec<String>,
    /// What the interpreter cannot serve, each a warning with its reason: an `extern fn` nothing
    /// defines (W0021), a generated file where hand-written Rust belongs, a module compiled
    /// out. The load goes on; a call into one traps if it runs.
    pub unserved: Vec<String>,
    /// Every `extern fn` the packages' `.wj` code declares.
    pub declared: Vec<DeclaredExtern>,
    /// Every C symbol the packages' `ffi` code defines (`extern "C" fn` items).
    pub defined: BTreeSet<String>,
    /// Some package has an `ffi` module (the program has a Rust half to check the declarations
    /// against).
    pub ffi_seen: bool,
    /// The `ffi` modules that are build output and so are not mounted: what they define is not in
    /// `defined`.
    built_ffi: Vec<BuiltFfi>,
    /// The project's package graph (the one the compiled build generates crates from): every
    /// Windjammer package reached, dependencies before dependents.
    pub steps: Vec<BuildStep>,
}

impl PkgHalves {
    /// Host key input: the generated crates, the contents of every file they mount, and the sources
    /// of the sibling packages they link and of everything those depend on, with the compiler
    /// that generates them.
    pub fn key_text(&self) -> String {
        self.key_text_with(&crate::compiler::incremental::compiler_build_identity())
    }

    /// [`PkgHalves::key_text`] for a compiler identified by `compiler`.
    pub fn key_text_with(&self, compiler: &str) -> String {
        let mut s = String::new();
        let mut linked: Vec<&Path> = Vec::new();
        for c in &self.crates {
            s.push_str(&c.dir_name);
            s.push_str(&c.cargo_toml);
            s.push_str(&c.lib_rs);
            for f in &c.inputs {
                s.push_str(&f.display().to_string());
                s.push_str(&std::fs::read_to_string(f).unwrap_or_default());
            }
            for sib in &c.siblings {
                s.push_str(&sib.key);
                linked.push(&sib.dir);
            }
        }
        if linked.is_empty() {
            return s;
        }
        // a sibling's generated crate is a function of its sources, of the packages it depends on
        // (transitively) and of the compiler
        s.push_str(compiler);
        for step in self.closure(&linked) {
            let (Some(root), Some(src)) = (step.node.root.as_deref(), step.node.source_root())
            else {
                continue;
            };
            s.push_str(&step.dir.display().to_string());
            s.push_str(&crate::cli::dep_gens::source_inputs_hash(root, &src));
        }
        s
    }

    /// The steps of `dirs` and of every package they depend on, in graph order.
    fn closure(&self, dirs: &[&Path]) -> Vec<&BuildStep> {
        let mut wanted: Vec<PathBuf> = dirs.iter().map(|d| d.to_path_buf()).collect();
        for step in self.steps.iter().rev() {
            if wanted.contains(&step.dir) {
                wanted.extend(step.depends_on.iter().cloned());
            }
        }
        self.steps
            .iter()
            .filter(|st| wanted.contains(&st.dir))
            .collect()
    }

    /// Generate the `gen/` crate of every sibling a crate links (and of what those depend on),
    /// before cargo runs. The packages come from the project's own graph, so nothing is
    /// resolved (or written) from a dependency's directory; a sibling that is not part of that
    /// graph is an error.
    pub fn build_siblings(&self, out: Output, note: &mut dyn FnMut(&str)) -> Result<(), String> {
        let wanted: Vec<PathBuf> = self
            .crates
            .iter()
            .flat_map(|c| &c.siblings)
            .map(|s| s.dir.clone())
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        if let Some(missing) = wanted
            .iter()
            .find(|d| !self.steps.iter().any(|st| &st.dir == *d))
        {
            return Err(format!(
                "the sibling package {} named by a package's Rust half is not a dependency in this \
                    project's package graph",
                missing.display()
            ));
        }
        crate::cli::dep_gens::build_steps(&self.steps, Some(&wanted), out, note)
            .map_err(|e| format!("building the sibling packages the Rust half names: {e}"))
    }

    /// Write the crates under `host_dir/pkgs/`; returns their `[dependencies]` lines for the host.
    /// Call after `build_siblings`: a sibling is linked as the package its generated
    /// `gen/Cargo.toml` declares.
    pub fn write(&self, host_dir: &Path) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        for c in &self.crates {
            let dir = host_dir.join("pkgs").join(&c.dir_name);
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let mut manifest = c.cargo_toml.clone();
            for sib in &c.siblings {
                manifest.push_str(&sibling_line(sib)?);
            }
            std::fs::write(dir.join("Cargo.toml"), manifest).map_err(|e| e.to_string())?;
            std::fs::write(dir.join("lib.rs"), &c.lib_rs).map_err(|e| e.to_string())?;
            lines.push(format!(
                "{} = {{ path = {} }}",
                c.dir_name,
                toml_str(&format!("pkgs/{}", c.dir_name))
            ));
        }
        Ok(lines)
    }
}

/// The dependency line linking a sibling's generated crate. The package is named as the crate's own
/// `Cargo.toml` names it (the compiled build writes `-` as `_` and prefers `[project].name`), as
/// `Cargo.toml` generation does for a path dependency.
fn sibling_line(sib: &Sibling) -> Result<String, String> {
    let gen = sib.dir.join("gen");
    let manifest = gen.join("Cargo.toml");
    let declared = std::fs::read_to_string(&manifest)
        .map_err(|e| {
            format!(
                "{}: {e} (the sibling `{}` is not generated)",
                manifest.display(),
                sib.key
            )
        })?
        .parse::<toml::Value>()
        .map_err(|e| format!("{}: {e}", manifest.display()))?
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("{}: no [package] name", manifest.display()))?;
    let rename = if declared == sib.key {
        String::new()
    } else {
        format!("package = {}, ", toml_str(&declared))
    };
    // the form the compiled build writes: forward slashes, no `\\?\` prefix, nothing `{:?}` would
    // escape
    let path = crate::cargo_toml::dependency_management::sanitize_path_for_toml(&gen);
    Ok(format!(
        "{} = {{ {rename}path = {} }}\n",
        sib.key,
        toml_str(&path)
    ))
}

/// The packages whose Rust half the program can reach: the root package (named by its library name)
/// and every Windjammer path dependency, `(crate name, package directory)`.
fn packages(project_root: &Path, graph: &PackageGraph) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    if let Some(name) = crate::module_system::project::own_lib_name(project_root) {
        out.push((name, project_root.to_path_buf()));
    }
    for n in graph
        .declares
        .iter()
        .filter(|n| n.kind == crate::package::graph::DepKind::Windjammer)
    {
        if let Some(root) = n.root.clone() {
            if !out.iter().any(|(_, d)| d == &root) {
                out.push((n.crate_name(), root));
            }
        }
    }
    out
}

/// Is `file` a `mod.rs` the compiled build wrote? The check in front of every mount of a package's
/// Rust: such a file is not hand-written, and it can declare modules that exist only as `.wj`
/// sources.
fn is_build_output(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| crate::module_system::is_generated_mod_rs(&t))
}

/// The warning for a build output that is not mounted. `lost` says what the run cannot call without
/// it.
fn build_output_note(file: &Path, lost: &str, keep: &str) -> String {
    format!("`{}` is output of the compiled build (its header says so), not hand-written Rust, so {lost}; delete it from the sources or keep the hand-written bodies in {keep}", file.display())
}

/// Every `.rs` file under `dir` (what a mounted module directory may pull in).
fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

/// The `extern fn` declarations of the parsed programs, first declaration of each name.
fn externs(
    programs: &[&'static crate::parser::Program<'static>],
) -> Vec<&'static FunctionDecl<'static>> {
    fn walk(items: &'static [Item<'static>], out: &mut Vec<&'static FunctionDecl<'static>>) {
        for it in items {
            match it {
                Item::Function { decl, .. } if decl.is_extern => {
                    if !out.iter().any(|d| d.name == decl.name) {
                        out.push(decl);
                    }
                }
                Item::Mod { items, .. } => walk(items, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    for p in programs {
        walk(&p.items, &mut out);
    }
    out
}

fn parse_wj(file: &Path, src: &str) -> Result<&'static crate::parser::Program<'static>, String> {
    let tokens = crate::lexer::Lexer::new(src).tokenize_with_locations();
    let mut parser =
        crate::parser::Parser::new_with_source(tokens, file.display().to_string(), src.to_string());
    let program = parser.parse()?;
    Ok(Box::leak(Box::new(program)))
}

fn is_string(t: &Type) -> bool {
    matches!(t, Type::String) || matches!(t, Type::Custom(n) if n == "string" || n == "String")
}

/// A TOML value written inline (`{ path = "..", features = [..] }`).
fn inline(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => toml_str(s),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => f.to_string(),
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Datetime(d) => d.to_string(),
        toml::Value::Array(a) => {
            format!("[{}]", a.iter().map(inline).collect::<Vec<_>>().join(", "))
        }
        toml::Value::Table(t) => format!(
            "{{ {} }}",
            t.iter()
                .map(|(k, v)| format!("{k} = {}", inline(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Is the Cargo dependency `name` one the generated crate does not carry: a Windjammer package (its
/// Rust is generated; the host links it from the sibling's generated manifest, never from this
/// line) or `windjammer-runtime` (replaced by this compiler's runtime)? "A Windjammer package" is
/// the rule WJ0221 uses (`cargo_edges::windjammer_link`), so a `path = "../sib/build"` entry is one
/// too.
fn dep_dropped(pkg_dir: &Path, name: &str, spec: &toml::Value) -> bool {
    name == "windjammer-runtime"
        || crate::package::cargo_edges::windjammer_link(pkg_dir, spec).is_some()
}

/// The lines of one Cargo dependency table for the generated crate: paths absolute, Windjammer
/// packages left out (their Rust is generated), `windjammer-runtime` left out (replaced by this
/// compiler's runtime).
fn table_lines(pkg_dir: &Path, deps: &toml::Table) -> Vec<String> {
    let mut lines = Vec::new();
    for (name, spec) in deps {
        if dep_dropped(pkg_dir, name, spec) {
            continue;
        }
        let mut spec = spec.clone();
        if let Some(t) = spec.as_table_mut() {
            if let Some(p) = t
                .get("path")
                .and_then(|p| p.as_str())
                .map(|p| pkg_dir.join(p))
            {
                let abs = std::fs::canonicalize(&p).unwrap_or(p);
                t.insert(
                    "path".into(),
                    toml::Value::String(abs.display().to_string()),
                );
            }
        }
        lines.push(format!("{name} = {}", inline(&spec)));
    }
    lines
}

/// The package's `[target.<key>.dependencies]` tables for the generated crate: `(key, lines)`.
fn target_dependencies(pkg_dir: &Path, cargo: &toml::Value) -> Vec<(String, Vec<String>)> {
    let Some(targets) = cargo.get("target").and_then(|t| t.as_table()) else {
        return Vec::new();
    };
    targets
        .iter()
        .filter_map(|(key, t)| {
            Some((
                key.clone(),
                table_lines(pkg_dir, t.get("dependencies")?.as_table()?),
            ))
        })
        .filter(|(_, lines)| !lines.is_empty())
        .collect()
}

/// The dependencies the generated Cargo.toml writes (`[dependencies]` and the target tables), with
/// whether each is optional.
fn written_deps(pkg_dir: &Path, cargo: &toml::Value) -> BTreeMap<String, bool> {
    let tables = cargo
        .get("dependencies")
        .and_then(|d| d.as_table())
        .into_iter()
        .chain(
            cargo
                .get("target")
                .and_then(|t| t.as_table())
                .into_iter()
                .flat_map(|t| t.values().filter_map(|t| t.get("dependencies")?.as_table())),
        );
    let mut out = BTreeMap::new();
    for deps in tables {
        for (name, spec) in deps
            .iter()
            .filter(|(n, spec)| !dep_dropped(pkg_dir, n, spec))
        {
            let optional = spec
                .get("optional")
                .and_then(|o| o.as_bool())
                .unwrap_or(false);
            out.insert(name.clone(), optional);
        }
    }
    out
}

/// The `windjammer-runtime` dependency line: this compiler's runtime at `rt` with the features the
/// sources need.
fn runtime_line<S: AsRef<str>>(rt: &Path, feats: &[S]) -> String {
    let feats = feats
        .iter()
        .map(|f| toml_str(f.as_ref()))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "windjammer-runtime = {{ path = {}, default-features = false, features = [{feats}] }}",
        toml_str(&rt.display().to_string())
    )
}

/// The package's Cargo `[dependencies]` for the generated crate (see `table_lines`), and this
/// compiler's runtime when the sources use it.
fn dependency_lines(pkg_dir: &Path, cargo: &toml::Value, sources: &[String]) -> Vec<String> {
    let mut lines = cargo
        .get("dependencies")
        .and_then(|d| d.as_table())
        .map(|d| table_lines(pkg_dir, d))
        .unwrap_or_default();
    if sources.iter().any(|s| s.contains("windjammer_runtime")) {
        let rt = crate::cargo_toml::dependency_management::find_windjammer_runtime_path_with(None);
        let map = crate::cargo_toml::runtime_features::FeatureMap::load(&rt);
        let feats = crate::cargo_toml::runtime_features::runtime_features(
            map.as_ref(),
            sources.iter().map(|s| s.as_str()),
        );
        lines.push(runtime_line(&rt, &feats));
    }
    lines
}

/// The features the host crate has on: the closure of `default` over the allowlisted feature table.
/// `x/f` on an optional dependency `x` also enables `x` (its implicit feature), unless some feature
/// names `dep:x` (then `x` is no feature) or the entry is the weak `x?/f`.
fn enabled_features(cargo: &toml::Value, written: &BTreeMap<String, bool>) -> BTreeSet<String> {
    let table = feature_table(cargo, written);
    crate::package::rust_surface_gen::locate::enabled_closure(
        vec!["default".to_string()],
        &table,
        |d| written.get(d) == Some(&true),
    )
}

/// The package's `[features]` as the generated Cargo.toml writes them: only what refers to a
/// feature of the table or to a dependency the generated Cargo.toml writes (`dep:x`, `x/f`, `x?/f`,
/// a bare `x` that is an optional dependency's implicit feature) is kept, so the manifest never
/// names what is not there.
fn feature_table(
    cargo: &toml::Value,
    written: &BTreeMap<String, bool>,
) -> BTreeMap<String, Vec<String>> {
    let Some(features) = cargo.get("features").and_then(|f| f.as_table()) else {
        return BTreeMap::new();
    };
    let entries = |v: &toml::Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e.as_str().map(str::to_string))
            .collect()
    };
    // an optional dependency named by `dep:x` anywhere has no implicit feature `x`
    let explicit: BTreeSet<String> = features
        .values()
        .flat_map(entries)
        .filter_map(|e| e.strip_prefix("dep:").map(str::to_string))
        .collect();
    features
        .iter()
        .map(|(name, v)| {
            let kept = entries(v)
                .into_iter()
                .filter(|e| match e.split_once('/') {
                    Some((dep, _)) => written.contains_key(dep.trim_end_matches('?')),
                    None => match e.strip_prefix("dep:") {
                        Some(dep) => written.get(dep) == Some(&true),
                        None => {
                            features.contains_key(e)
                                || (written.get(e) == Some(&true) && !explicit.contains(e))
                        }
                    },
                })
                .collect();
            (name.clone(), kept)
        })
        .collect()
}

/// `name = [..]` lines for a feature table.
fn feature_lines(table: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    table
        .iter()
        .map(|(name, entries)| {
            let key = if name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                name.clone()
            } else {
                toml_str(name)
            };
            let entries: Vec<String> = entries.iter().map(|e| toml_str(e)).collect();
            format!("{key} = [{}]", entries.join(", "))
        })
        .collect()
}

/// The shim module for `externs`: the declarations as the compiled build writes them (`string` is
/// `FfiString`) and an owned wrapper per extern that converts as the compiled call site does.
fn extern_shims(decls: &[&FunctionDecl<'_>], sigs: &[CrateFnSig]) -> String {
    use crate::interpreter::crate_host::gen::rust_type;
    let ffi = "::windjammer_runtime::ffi";
    let mut raw = String::new();
    let mut wrap = String::new();
    for (d, sig) in decls.iter().zip(sigs) {
        let mut rp = Vec::new();
        let mut wp = Vec::new();
        let mut args = Vec::new();
        for (p, (_, _, w)) in d.parameters.iter().zip(&sig.params) {
            if is_string(&p.type_) {
                rp.push(format!("{}: {ffi}::FfiString", p.name));
                args.push(format!("{ffi}::string_to_ffi({})", p.name));
            } else {
                rp.push(format!("{}: {}", p.name, rust_type(w)));
                args.push(p.name.clone());
            }
            wp.push(format!("{}: {}", p.name, rust_type(w)));
        }
        let str_ret = d.return_type.as_ref().is_some_and(is_string);
        let ret = rust_type(&sig.ret);
        let raw_ret = if str_ret {
            format!("{ffi}::FfiString")
        } else {
            ret.clone()
        };
        raw.push_str(&format!(
            "        pub fn {}({}) -> {raw_ret};\n",
            d.name,
            rp.join(", ")
        ));
        let call = format!("raw::{}({})", d.name, args.join(", "));
        let body = if str_ret {
            format!("{ffi}::ffi_to_string(unsafe {{ {call} }})")
        } else {
            format!("unsafe {{ {call} }}")
        };
        wrap.push_str(&format!(
            "    pub fn {}({}) -> {ret} {{\n        {body}\n    }}\n",
            d.name,
            wp.join(", ")
        ));
    }
    format!("pub mod __wj_extern {{\n    mod raw {{\n        #[allow(improper_ctypes, clashing_extern_declarations)]\n        extern \"C\" {{\n{raw}        }}\n    }}\n{wrap}}}\n")
}

/// The Rust modules the parsed `.wj` programs reach as `crate::<module>` (not from text, so a
/// mention in a comment or a string does not count): `use` items, `use` statements in bodies,
/// `crate::m::f(..)` and `crate::m::S { .. }` paths, in function and method bodies, trait default
/// bodies, `const` / `static` initializers and item macros.
fn wj_wanted_modules(programs: &[&crate::parser::Program<'_>]) -> BTreeSet<String> {
    use crate::check::visit::{walk_block, walk_expr, Visitor};
    use crate::parser::{Expression, Statement};
    struct Paths(BTreeSet<String>);
    impl Paths {
        fn path(&mut self, name: &str) {
            let segments: Vec<String> = name.split("::").map(str::to_string).collect();
            if segments.len() >= 3 {
                self.0.extend(wj_use_module(&segments));
            }
        }
    }
    impl Visitor for Paths {
        fn stmt(&mut self, s: &Statement<'_>) {
            if let Statement::Use { path, .. } = s {
                self.0.extend(wj_use_module(path));
            }
        }
        fn expr(&mut self, e: &Expression<'_>) {
            match e {
                Expression::Identifier { name, .. } | Expression::StructLiteral { name, .. } => {
                    self.path(name)
                }
                _ => {}
            }
        }
    }
    fn walk(items: &[Item<'_>], out: &mut Paths) {
        for it in items {
            match it {
                Item::Use { path, .. } => out.0.extend(wj_use_module(path)),
                Item::Mod { items, .. } => walk(items, out),
                Item::Function { decl, .. } => walk_block(out, &decl.body),
                Item::Impl { block, .. } => block
                    .functions
                    .iter()
                    .for_each(|f| walk_block(out, &f.body)),
                Item::Trait { decl, .. } => decl
                    .methods
                    .iter()
                    .filter_map(|m| m.body.as_ref())
                    .for_each(|b| walk_block(out, b)),
                Item::Const { value, .. } | Item::Static { value, .. } => walk_expr(out, value),
                Item::Macro { expr, .. } => walk_expr(out, expr),
                _ => {}
            }
        }
    }
    let mut out = Paths(BTreeSet::new());
    for p in programs {
        walk(&p.items, &mut out);
    }
    out.0
}

/// The direct Windjammer dependencies a package declares in its `wj.toml` (`declares`, from the
/// project's package graph) that its mounted Rust files name as a crate (`types::Key`), as
/// siblings. Only a package with no Cargo manifest of its own qualifies: its Rust is the `gen/`
/// crate the compiled build links. A first path segment that names a module of the package itself
/// (`is_local`, or a `mod` the mounted files declare) is that module, not a crate: a local
/// `mod types` next to a dependency named `types` links nothing.
fn rust_siblings(
    declares: &[DepNode],
    inputs: &[PathBuf],
    is_local: &dyn Fn(&str) -> bool,
) -> Vec<Sibling> {
    let declared: BTreeSet<String> = inputs.iter().flat_map(|f| rust_declared_mods(f)).collect();
    // an absolute path (`::types::Key`) names a crate whatever modules the package declares
    let used: BTreeSet<String> = inputs
        .iter()
        .flat_map(|f| rust_path_roots(f))
        .filter(|r| !declared.contains(r) && !is_local(r))
        .chain(inputs.iter().flat_map(|f| rust_absolute_roots(f)))
        .collect();
    let mut out: Vec<Sibling> = Vec::new();
    for n in declares
        .iter()
        .filter(|n| n.kind == crate::package::graph::DepKind::Windjammer)
    {
        let Some(root) = n
            .root
            .clone()
            .filter(|r| r.join("wj.toml").is_file() && !r.join("Cargo.toml").is_file())
        else {
            continue;
        };
        if !used.contains(&n.crate_name()) || out.iter().any(|s| s.key == n.crate_name()) {
            continue;
        }
        out.push(Sibling {
            key: n.crate_name(),
            dir: std::fs::canonicalize(&root).unwrap_or(root),
        });
    }
    out
}

/// The mounts of the Rust modules of one package: the modules the `.wj` sources import, and the
/// closure of the modules those use (`crate::Y`, `super::Y` from a module at the crate root, root
/// `pub use` re-exports), mounted without functions of their own so the module that imports them
/// compiles.
struct Mount<'a> {
    mods: &'a [RustMod],
    root_uses: &'a [RootUse],
    wj_module: &'a dyn Fn(&str) -> bool,
    /// The crates a root `pub use` may name (the dependencies the generated crate carries, `std`,
    /// ..).
    ext_crates: &'a BTreeSet<String>,
    lib_rs: String,
    inputs: Vec<PathBuf>,
    notes: Vec<String>,
    /// The declarations (indexes into `mods`) already mounted: a name may be declared more than
    /// once (one per platform), and every declaration is mounted.
    mounted: BTreeSet<usize>,
    /// Files already taken as inputs, so a file declared twice is scanned once.
    files: BTreeSet<PathBuf>,
    emitted: BTreeSet<usize>,
    /// Mounted files not scanned yet, with their module depth.
    queue: Vec<(PathBuf, usize)>,
}

impl Mount<'_> {
    fn mount_text(m: &RustMod) -> String {
        let cfg: String = m.cfg.iter().map(|c| format!("{c}\n")).collect();
        format!(
            "{cfg}#[path = {:?}]\npub mod {};\n",
            m.file.display().to_string(),
            m.name
        )
    }

    /// Record a mounted module's files (its declared children too) as inputs and queue them for
    /// scanning.
    fn take_files(&mut self, file: &Path) {
        if !self.files.insert(file.to_path_buf()) {
            return;
        }
        let (files, notes) = module_files(file);
        self.notes.extend(notes);
        for (f, depth) in files {
            self.files.insert(f.clone());
            self.inputs.push(f.clone());
            self.queue.push((f, depth));
        }
    }

    /// Mount declaration `i` of `mods`, whose files and uses are then followed.
    fn mount(&mut self, i: usize) {
        if self.mounted.insert(i) {
            let mods = self.mods;
            self.lib_rs.push_str(&Self::mount_text(&mods[i]));
            self.take_files(&mods[i].file);
        }
    }

    fn skipped(&mut self, from: &Path, name: &str, why: &str) {
        self.notes.push(format!(
            "`{}` uses `crate::{name}`, which is {why}, so the host does not \
            mount it and its build may fail",
            from.display()
        ));
    }

    /// `name`, reached as `crate::<name>` from `from` (a Rust file) or from the `.wj` sources
    /// (`None`).
    fn want(&mut self, name: &str, from: Option<&Path>) {
        let skip = |this: &mut Self, why: &str| {
            if let Some(f) = from {
                this.skipped(f, name, why);
            }
        };
        if name == "*" {
            if let Some(f) = from {
                self.notes.push(format!(
                    "`{}` globs the crate root (`use crate::*` or `use \
                    super::*`), so the host cannot tell which modules it needs and mounts none \
                        for it; name them (`use crate::clock::ticks`)",
                    f.display()
                ));
            }
            return;
        }
        if (self.wj_module)(name) {
            return skip(self, "a Windjammer module of the package");
        }
        let mods = self.mods;
        let decls: Vec<usize> = (0..mods.len()).filter(|&i| mods[i].name == name).collect();
        if !decls.is_empty() {
            if name == "ffi" {
                return skip(
                    self,
                    "the package's `ffi` directory, mounted only for its extern fns",
                );
            }
            for i in decls {
                let m = &mods[i];
                if is_build_output(&m.file) {
                    if let Some(f) = from {
                        let lost = format!(
                            "`{}` (which uses `crate::{name}`) may not build in the host",
                            f.display()
                        );
                        self.notes.push(build_output_note(
                            &m.file,
                            &lost,
                            &format!("a Rust module `{name}` without a generated header"),
                        ));
                    }
                    continue;
                }
                self.mount(i);
            }
            return;
        }
        // a name the library root re-exports (`pub use error::Error;`): the host root re-exports it
        // too
        let named: Vec<usize> = (0..self.root_uses.len())
            .filter(|&i| self.root_uses[i].name == name)
            .collect();
        let wanted = if named.is_empty() {
            // a glob re-export (`pub use error::*;`) may provide it, or it is an item of `lib.rs`:
            // the note stays
            skip(
                self,
                "an item of the library root itself (or of a glob re-export of it), not a module",
            );
            (0..self.root_uses.len())
                .filter(|&i| self.root_uses[i].glob)
                .collect()
        } else {
            named
        };
        for i in wanted {
            let r = self.root_uses[i].clone();
            let Some(first) = r.path.first().cloned() else {
                continue;
            };
            let prefix = if mods.iter().any(|m| m.name == first) {
                "crate::"
            } else if self.ext_crates.contains(&first) {
                "::"
            } else {
                if let Some(f) = from {
                    let what = if (self.wj_module)(&first) {
                        "a Windjammer module of the package, which the host does not have"
                    } else {
                        "neither a Rust module of the package nor a dependency the host carries"
                    };
                    let note = format!(
                        "the library root re-exports `{}` from `{first}`, which is \
                        {what}, so `{}` (which uses `crate::{}`) may not build in the host",
                        r.name,
                        f.display(),
                        r.name
                    );
                    if !self.notes.contains(&note) {
                        self.notes.push(note);
                    }
                }
                continue;
            };
            if self.emitted.insert(i) {
                let cfg: String = r.cfg.iter().map(|c| format!("{c}\n")).collect();
                let target = r.path.join("::");
                let line = match (r.glob, r.path.last()) {
                    (true, _) => format!("{cfg}pub use {prefix}{target}::*;\n"),
                    (false, Some(last)) if *last != r.name => {
                        format!("{cfg}pub use {prefix}{target} as {};\n", r.name)
                    }
                    _ => format!("{cfg}pub use {prefix}{target};\n"),
                };
                self.lib_rs.push_str(&line);
            }
            if prefix == "crate::" {
                self.want(&first, from);
            }
        }
    }

    /// Scan every queued file for the modules it uses until nothing new is mounted.
    fn close(&mut self) {
        while let Some((file, depth)) = self.queue.pop() {
            for name in crate_modules_used(&file, depth) {
                self.want(&name, Some(&file));
            }
        }
    }
}

fn package_half(
    krate: &str,
    dir: &Path,
    declares: &[DepNode],
    host: &HostTarget,
    out: &mut PkgHalves,
) {
    let Ok(cargo_text) = std::fs::read_to_string(dir.join("Cargo.toml")) else {
        return;
    };
    // a `Cargo.toml` that does not parse is reported by the WJ0221 check
    // (`cargo_edges::undeclared`), which stops the load
    let Ok(cargo) = cargo_text.parse::<toml::Value>() else {
        return;
    };
    let lib_rel = cargo
        .get("lib")
        .and_then(|l| l.get("path"))
        .and_then(|p| p.as_str())
        .unwrap_or("src/lib.rs")
        .to_string();
    let lib = dir.join(&lib_rel);
    // every `.wj` is parsed once; one that does not parse (a fixture, on purpose) is a note, not an
    // error
    let mut parsed: Vec<(PathBuf, &'static crate::parser::Program<'static>, bool)> = Vec::new();
    for f in wj_files(dir) {
        let Ok(src) = std::fs::read_to_string(&f) else {
            continue;
        };
        match parse_wj(&f, &src) {
            Ok(p) => parsed.push((f, p, src.contains("extern"))),
            Err(e) => out.unserved.push(format!(
                "`{}` does not parse ({e}), so the `crate::` modules it names are not mounted",
                f.display()
            )),
        }
    }
    let programs_all: Vec<&crate::parser::Program<'_>> =
        parsed.iter().map(|(_, p, _)| *p).collect();
    let wanted = wj_wanted_modules(&programs_all);
    let src_root = if dir.join("src").is_dir() {
        dir.join("src")
    } else {
        dir.to_path_buf()
    };
    let dir_name = format!("wj_pkg_{krate}");
    let mut lib_rs = String::from("// generated by wj (crate host: a package's own Rust half). Do not edit.\n#![allow(dead_code, unused_imports, unused_variables, non_snake_case, clippy::all)]\n");
    let mut sigs = Vec::new();
    let all_modules = rust_mods(&lib);
    // the features the generated Cargo.toml writes, and the ones its default features turn on
    let written = written_deps(dir, &cargo);
    let feature_table = feature_table(&cargo, &written);
    let features = enabled_features(&cargo, &written);
    let env = Env {
        features: &features,
        target: host.get(),
    };
    let ext_crates: BTreeSet<String> = ["std", "core", "alloc"]
        .into_iter()
        .map(String::from)
        .chain(written.keys().map(|n| n.replace('-', "_")))
        .collect();
    let lib_uses = root_uses(&lib);
    let is_wj_module = |module: &str| {
        src_root.join(format!("{module}.wj")).is_file()
            || src_root.join(module).join("mod.wj").is_file()
    };
    let mut mount = Mount {
        mods: &all_modules,
        root_uses: &lib_uses,
        wj_module: &is_wj_module,
        ext_crates: &ext_crates,
        lib_rs: String::new(),
        inputs: Vec::new(),
        notes: Vec::new(),
        mounted: BTreeSet::new(),
        files: BTreeSet::new(),
        emitted: BTreeSet::new(),
        queue: Vec::new(),
    };
    // Rust modules the `.wj` sources import as `crate::X` (a Windjammer module of that name wins)
    let mut sig_decls: BTreeSet<(String, PathBuf)> = BTreeSet::new();
    let mut gated_off: Vec<(&RustMod, Cfg)> = Vec::new();
    let mut seeded: BTreeSet<&str> = BTreeSet::new();
    for (idx, m) in all_modules.iter().enumerate() {
        let (module, file) = (&m.name, &m.file);
        if module == "ffi" || is_wj_module(module) || !wanted.contains(module) {
            continue;
        }
        let Some(parent) = file.parent() else {
            continue;
        };
        if is_build_output(file) {
            let lost = format!(
                "the interpreter cannot call the functions of `crate::{module}` in `{krate}`"
            );
            out.unserved.push(build_output_note(
                file,
                &lost,
                &format!("a Rust module `{module}` without a generated header"),
            ));
            continue;
        }
        // compiled out by its own gate (a feature that is not on, another platform), or a gate the
        // host cannot decide: either way no signatures. The declaration is still mounted,
        // gated as written, so its files and uses are followed.
        let gate = cfg::of_lines(&m.cfg, env);
        if gate != Cfg::On {
            gated_off.push((m, gate));
            mount.mount(idx);
            continue;
        }
        seeded.insert(module);
        // a file declared twice (a gate each) has its signatures written once
        if !sig_decls.insert((module.clone(), file.clone())) {
            mount.mount(idx);
            continue;
        }
        let source = crate::package::rust_surface_gen::CrateSource {
            name: krate.to_string(),
            package: krate.to_string(),
            version: "0.0.0".into(),
            dir: parent.to_path_buf(),
            lib: file
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            features: features.clone(),
        };
        let generated = match crate::package::rust_surface_gen::generate(&source) {
            Ok(g) => g,
            Err(e) => {
                out.skipped
                    .push(format!("`crate::{module}` of `{krate}`: {e}"));
                continue;
            }
        };
        let text = crate::package::rust_surface_gen::render(
            &generated,
            crate::package::rust_surface_gen::Mode::Cache,
            None,
        );
        let surface = crate::package::rust_surface::parse_surface(krate, file.clone(), text);
        let bytes = crate::interpreter::crate_host::sig::byte_monomorphs(&surface.text);
        let scope = Opaque {
            krate,
            types: &[],
            self_ty: None,
        };
        for f in &surface.fns {
            match crate_fn_sig_in(&scope, f) {
                Ok(mut sig) => {
                    if let Some((_, names)) = bytes.iter().find(|(n, _)| *n == sig.name) {
                        sig.bytes_or_str = sig
                            .params
                            .iter()
                            .enumerate()
                            .filter(|(_, (p, _, _))| names.contains(p))
                            .map(|(i, _)| i)
                            .collect();
                    }
                    sig.call = Some(format!("::{dir_name}::{module}::{}", sig.name));
                    sig.name = format!("{module}::{}", sig.name);
                    sigs.push(sig);
                }
                Err(why) => out.skipped.push(why),
            }
        }
        mount.mount(idx);
    }
    // a module no declaration of which is compiled in has no functions the interpreter can call
    for (m, gate) in gated_off
        .iter()
        .filter(|(m, _)| !seeded.contains(m.name.as_str()))
    {
        let why = match gate {
            Cfg::Unknown(w) => format!(
                "its gate `{w}` cannot be decided for the host (it depends \
                on something other than the default features and the target), so no signatures \
                    are made for it"
            ),
            _ => "it is compiled out of the host (its default features and the target of this \
                machine turn it off)"
                .to_string(),
        };
        let note = format!(
            "`crate::{}` of `{krate}` ({}): {why}, so the interpreter cannot call its functions",
            m.name,
            m.cfg.join(" ")
        );
        if !out.unserved.contains(&note) {
            out.unserved.push(note);
        }
    }
    // names the `.wj` sources import that the library root re-exports (`crate::Error`)
    for name in &wanted {
        if !all_modules.iter().any(|m| &m.name == name) {
            mount.want(name, None);
        }
    }
    // Rust modules the mounted ones use as `crate::Y` (and so on), decided from the parsed Rust
    // items
    mount.close();
    let Mount {
        lib_rs: mounts,
        mut inputs,
        notes: mount_notes,
        ..
    } = mount;
    lib_rs.push_str(&mounts);
    out.unserved.extend(mount_notes);
    // `extern fn`s whose bodies the package's `ffi` directory provides (the compiled test build
    // mounts the same one)
    let ffi_dir = [dir.join("ffi"), dir.join("src").join("ffi")]
        .into_iter()
        .find(|d| d.join("mod.rs").is_file());
    // every `extern fn` this package declares: `collect` warns about the ones nothing serves, once
    // every `ffi` is read
    let programs: Vec<&'static crate::parser::Program<'static>> = parsed
        .iter()
        .filter(|(_, _, ext)| *ext)
        .map(|(_, p, _)| *p)
        .collect();
    for (file, program, _) in parsed.iter().filter(|(_, _, ext)| *ext) {
        for d in externs(&[*program]) {
            out.declared.push(DeclaredExtern {
                name: d.name.clone(),
                krate: krate.to_string(),
                file: file.clone(),
                sig: ExternSig::of_decl(d),
            });
        }
    }
    out.ffi_seen |= ffi_dir.is_some();
    let built = |d: &PathBuf| is_build_output(&d.join("mod.rs"));
    if let Some(ffi_dir) = ffi_dir.as_ref().filter(|d| built(d)) {
        // never mounted, so what its files define is not served; `undefined_externs` says so once
        // every `ffi` is read
        let mut paths = Vec::new();
        rs_files(ffi_dir, &mut paths);
        let defs = parse_all(&paths)
            .map(|f| extern_defs(&f))
            .unwrap_or_default();
        out.built_ffi.push(BuiltFfi {
            krate: krate.to_string(),
            mod_rs: ffi_dir.join("mod.rs"),
            defs,
        });
    } else if let Some(ffi_dir) = ffi_dir {
        let mod_rs = ffi_dir.join("mod.rs");
        let mut decls = Vec::new();
        let mut extern_sigs = Vec::new();
        // the hand-written Rust of `ffi/`, parsed once: a symbol is defined by an `extern "C" fn`
        // item, never by text
        let mut ffi_paths = Vec::new();
        rs_files(&ffi_dir, &mut ffi_paths);
        let ffi_files = match parse_all(&ffi_paths) {
            Ok(f) => f,
            Err(why) => {
                // Rust that does not parse would not compile in the compiled build either: stop the
                // load, naming the file
                out.problems.push(format!("extern fns of `{krate}`: {why}"));
                return;
            }
        };
        let defs = extern_defs(&ffi_files);
        out.defined.extend(defs.iter().cloned());
        for d in externs(&programs) {
            // an `extern fn` links by symbol: the package whose `ffi` code defines it serves it,
            // however many packages declare it (an app declares what a sibling's `ffi`
            // defines)
            if !defs.contains(&d.name) {
                continue;
            }
            match crate_fn_sig_in(
                &Opaque {
                    krate,
                    types: &[],
                    self_ty: None,
                },
                d,
            ) {
                Ok(mut sig) => {
                    sig.params.iter_mut().for_each(|(_, p, _)| *p = Pass::Owned);
                    sig.effects = None;
                    sig.call = Some(format!("::{dir_name}::__wj_extern::{}", d.name));
                    sig.ffi = Some(d.name.clone());
                    sig.name = format!("extern::{}", d.name);
                    decls.push(d);
                    extern_sigs.push(sig);
                }
                Err(why) => out.skipped.push(format!("extern {why}")),
            }
        }
        if !decls.is_empty() {
            lib_rs.push_str(&format!(
                "#[path = {:?}]\npub mod ffi;\n",
                mod_rs.display().to_string()
            ));
            lib_rs.push_str(&extern_shims(&decls, &extern_sigs));
            rs_files(&ffi_dir, &mut inputs);
            sigs.extend(extern_sigs);
        }
    }
    if sigs.is_empty() {
        return;
    }
    let mut sources: Vec<String> = inputs
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .collect();
    sources.push(lib_rs.clone());
    let mut cargo_toml = format!(
        "[package]\nname = {}\nversion = \"0.0.0\"\nedition = \"2021\"\n\
        publish = false\n\n[lib]\npath = \"lib.rs\"\n\n[dependencies]\n",
        toml_str(&dir_name)
    );
    for line in dependency_lines(dir, &cargo, &sources) {
        cargo_toml.push_str(&line);
        cargo_toml.push('\n');
    }
    for (key, lines) in target_dependencies(dir, &cargo) {
        cargo_toml.push_str(&format!("\n[target.{}.dependencies]\n", toml_str(&key)));
        for line in lines {
            cargo_toml.push_str(&line);
            cargo_toml.push('\n');
        }
    }
    if !feature_table.is_empty() {
        cargo_toml.push_str("\n[features]\n");
        for line in feature_lines(&feature_table) {
            cargo_toml.push_str(&line);
            cargo_toml.push('\n');
        }
    }
    // the host always links the sibling's generated crate itself (`sibling_line`): a Cargo entry
    // for a Windjammer package is not copied into the manifest (`dependency_lines`), and WJ0221
    // guarantees it is a declared `wj.toml` edge
    let is_local = |name: &str| all_modules.iter().any(|m| m.name == name) || is_wj_module(name);
    let siblings: Vec<Sibling> = rust_siblings(declares, &inputs, &is_local);
    out.sigs.extend(sigs);
    out.crates.push(PkgCrate {
        dir_name,
        cargo_toml,
        lib_rs,
        inputs,
        siblings,
    });
}

/// The Rust halves of the packages of the program rooted at `project_root`. The packages and what
/// each declares come from the project's package graph (what the compiled build uses), never from
/// resolving a dependency on its own. `bridged`: does the host bridge of this run (ADR-0023, `wj
/// run` only) provide the `extern fn` of this name.
pub fn collect(project_root: &Path, bridged: &dyn Fn(&str) -> bool) -> PkgHalves {
    let (mut out, host) = (PkgHalves::default(), HostTarget::default());
    let graph = match crate::package::graph::package_graph(project_root, false) {
        Ok(g) => {
            out.problems
                .extend(crate::package::cargo_edges::problems(project_root, &g));
            g
        }
        Err(e) => {
            // the error `wj check` and `wj build` give: nothing is served from a graph that does
            // not resolve
            out.problems.push(format!(
                "the package graph of {} does not resolve: {e}",
                project_root.display()
            ));
            return out;
        }
    };
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    for (krate, dir) in packages(project_root, &graph) {
        let declares: &[DepNode] = if canon(&dir) == canon(project_root) {
            &graph.declares
        } else {
            graph
                .steps
                .iter()
                .find(|st| st.dir == canon(&dir))
                .map(|st| st.declares.as_slice())
                .unwrap_or(&[])
        };
        package_half(&krate, &dir, declares, &host, &mut out);
    }
    let warnings = undefined_externs(&out, bridged);
    out.unserved.extend(warnings);
    out.steps = graph.steps;
    out
}

/// A warning for each declared `extern fn` that nothing serves: no mounted `ffi` defines it, the
/// host bridge does not provide it and the C library cannot run it (the same sources as
/// `Interpreter::extern_served`, asked before the program loads). When the reason is an
/// `ffi/mod.rs` that is build output, one warning per such file says so; the others are W0021 each.
/// Never an error: the compiled build may link a symbol the interpreter cannot see, and a
/// declaration nothing calls is harmless. Silent for a program without an `ffi` module, where the
/// load preflight reports the calls.
fn undefined_externs(halves: &PkgHalves, bridged: &dyn Fn(&str) -> bool) -> Vec<String> {
    if !halves.ffi_seen {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let unserved: Vec<&DeclaredExtern> = halves
        .declared
        .iter()
        .filter(|d| {
            let served = halves.defined.contains(&d.name)
                || bridged(&d.name)
                || d.sig.as_ref().is_some_and(ExternSig::in_c_library);
            !served && seen.insert(d.name.as_str())
        })
        .collect();
    let lost_to = |b: &BuiltFfi, d: &DeclaredExtern| b.krate == d.krate || b.defs.contains(&d.name);
    let mut out = Vec::new();
    for b in &halves.built_ffi {
        let n = unserved.iter().filter(|d| lost_to(b, d)).count();
        if n > 0 {
            let lost = format!(
                "{n} `extern fn`(s) of `{}` have no body the interpreter can call [ffi.extern_fn]",
                b.krate
            );
            out.push(build_output_note(
                &b.mod_rs,
                &lost,
                "`ffi/*.rs` without a generated mod.rs",
            ));
        }
    }
    let undefined = unserved
        .iter()
        .filter(|d| !halves.built_ffi.iter().any(|b| lost_to(b, d)));
    out.extend(undefined.map(|d| {
        format!(
            "W0021: extern fn `{0}` is declared in {1} but no package's `ffi` defines it as \
                `extern \"C\" fn {0}`, and the C library cannot serve it; check the spelling (a \
                call to it fails if it runs interpreted)",
            d.name,
            d.file.display()
        )
    }));
    out
}

/// Parse Rust files; the first that does not parse names itself (a decision is never taken from
/// text it could not read).
fn parse_all(paths: &[PathBuf]) -> Result<Vec<syn::File>, String> {
    paths
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
            syn::parse_file(&text)
                .map_err(|e| format!("{} does not parse as Rust: {e}", p.display()))
        })
        .collect()
}

/// The C symbols the parsed files define: every `extern "C" fn` item (a foreign declaration inside
/// `extern "C" { .. }` is a use, not a definition).
fn extern_defs(files: &[syn::File]) -> BTreeSet<String> {
    use syn::visit::Visit;
    struct Defs(BTreeSet<String>);
    impl<'ast> Visit<'ast> for Defs {
        fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
            let c_abi = f.sig.abi.as_ref().is_some_and(|a| {
                a.name
                    .as_ref()
                    .is_none_or(|n| matches!(n.value().as_str(), "C" | "C-unwind"))
            });
            if c_abi {
                self.0.insert(f.sig.ident.to_string());
            }
            syn::visit::visit_item_fn(self, f);
        }
    }
    let mut d = Defs(BTreeSet::new());
    files.iter().for_each(|f| d.visit_file(f));
    d.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::own_rust::names_module;

    #[test]
    fn a_module_is_named_by_a_whole_path_segment() {
        let t = vec!["use crate::trace_ffi::frame_count\n".to_string()];
        assert!(names_module(&t, "trace_ffi"));
        assert!(!names_module(&t, "trace"));
        assert!(!names_module(
            &["use mycrate::trace_ffi::x".to_string()],
            "trace_ffi"
        ));
    }

    #[test]
    fn inline_toml_keeps_tables_and_arrays() {
        let v: toml::Value =
            "x = { path = \"/a\", features = [\"web\"], default-features = false }"
                .parse()
                .unwrap();
        let s = inline(v.get("x").unwrap());
        assert!(
            s.contains("path = \"/a\"")
                && s.contains("features = [\"web\"]")
                && s.contains("default-features = false"),
            "{s}"
        );
    }

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// A run without a host bridge (`wj test`, the REPL).
    fn unbridged(_: &str) -> bool {
        false
    }

    fn parsed(src: &str) -> Vec<syn::File> {
        vec![syn::parse_file(src).unwrap()]
    }

    #[test]
    fn an_extern_is_served_by_the_package_whose_ffi_defines_it() {
        let ffi = parsed(
            "#[no_mangle]\npub extern \"C\" fn wal_delete_ffi(p: FfiString) -> bool { true }\n",
        );
        assert!(extern_defs(&ffi).contains("wal_delete_ffi"));
        assert!(!extern_defs(&ffi).contains("wal_delete"));
        assert!(!extern_defs(&ffi).contains("other_ffi"));
    }

    #[test]
    fn an_extern_is_defined_by_an_item_not_by_text() {
        // a comment, a string, a foreign declaration, a non-C function and a generic spelling the
        // old text search got wrong
        let decoys = parsed(
            "// pub extern \"C\" fn hidden_ffi(x: i64) -> i64 {}\n/* extern \"C\" \
            fn hidden_ffi( */\nconst S: &str = \"extern \\\"C\\\" fn hidden_ffi(\";\nextern \"C\" \
            { pub fn hidden_ffi(x: i64) -> i64; }\nfn hidden_ffi(x: i64) -> i64 { x }\n",
        );
        assert!(!extern_defs(&decoys).contains("hidden_ffi"));
        let spaced = parsed(
            "pub extern \"C\" fn   shown_ffi <T: Copy> (x: T) -> T { x }\nmod \
            inner { #[no_mangle] pub extern \"C\" fn nested_ffi() {} }\n",
        );
        assert!(
            extern_defs(&spaced).contains("shown_ffi")
                && extern_defs(&spaced).contains("nested_ffi")
        );
    }

    /// `sib` (its `ffi` defines `sib_twice_ffi`) and `app` (its `ffi` defines `app_quad_ffi`);
    /// `app`'s wj.toml declares `sib`.
    fn app_and_sibling(root: &Path) -> PathBuf {
        let sib = root.join("sib");
        write(
            &sib.join("wj.toml"),
            "[package]\nname = \"sib\"\nversion = \"0.1.0\"\n\n[lib]\n",
        );
        write(
            &sib.join("Cargo.toml"),
            "[package]\nname = \"sib\"\nversion = \"0.1.0\"\nedition = \
            \"2021\"\n\n[lib]\npath = \"lib.rs\"\n",
        );
        write(&sib.join("lib.rs"), "mod ffi;\n");
        write(&sib.join("ffi/mod.rs"), "pub mod helper;\n");
        write(
            &sib.join("ffi/helper.rs"),
            "#[no_mangle]\npub extern \"C\" fn sib_twice_ffi(x: i64) -> i64 {\n    x * 2\n}\n",
        );
        write(&sib.join("src/mod.wj"), "pub mod twice\n");
        write(
            &sib.join("src/twice.wj"),
            "extern fn sib_twice_ffi(x: i64) -> i64\n\npub fn \
            twice(x: i64) -> i64 {\n    sib_twice_ffi(x)\n}\n",
        );
        let app = root.join("app");
        write(
            &app.join("wj.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[lib]\n\n\
            [dependencies]\nsib = { path = \"../sib\" }\n",
        );
        write(
            &app.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \
            \"2021\"\n\n[lib]\npath = \"lib.rs\"\n",
        );
        write(&app.join("lib.rs"), "mod ffi;\n");
        write(&app.join("ffi/mod.rs"), "pub mod quad;\n");
        write(
            &app.join("ffi/quad.rs"),
            "#[no_mangle]\npub extern \"C\" fn app_quad_ffi(x: i64) -> i64 {\n    x * 4\n}\n",
        );
        write(&app.join("src/mod.wj"), "pub mod quad\n");
        write(
            &app.join("src/quad.wj"),
            "extern fn app_quad_ffi(x: i64) -> i64\n\npub fn quad(x: \
            i64) -> i64 {\n    app_quad_ffi(x)\n}\n",
        );
        app
    }

    /// Rust in `ffi/` that does not parse stops the load and names the file.
    #[test]
    fn an_ffi_file_that_does_not_parse_stops_the_load_naming_it() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path());
        write(&app.join("ffi/x.rs"), "pub fn broken( {\n");
        let halves = collect(&app, &unbridged);
        let all = halves.problems.join("\n");
        assert!(
            all.contains("x.rs") && all.contains("does not parse as Rust"),
            "{all}"
        );
    }

    /// An extern nothing serves is a W0021 warning naming the symbol and the declaring file, never
    /// a load error.
    #[test]
    fn an_extern_nothing_defines_warns_w0021_and_the_load_goes_on() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path());
        write(
            &app.join("src/quad.wj"),
            "extern fn app_quad_fff(x: i64) -> i64\nextern fn \
            app_quad_ffi(x: i64) -> i64\n\npub fn quad(x: i64) -> i64 {\n    app_quad_ffi(x)\n}\n",
        );
        let halves = collect(&app, &unbridged);
        assert!(halves.problems.is_empty(), "{:?}", halves.problems);
        assert_eq!(halves.crates.len(), 2, "both Rust halves are still served");
        let all = halves.unserved.join("\n");
        assert!(
            all.contains("W0021")
                && all.contains("app_quad_fff")
                && all.contains("quad.wj")
                && !all.contains("`app_quad_ffi`"),
            "{all}"
        );
        // the control: a symbol a sibling defines is not reported
        write(
            &app.join("src/quad.wj"),
            "extern fn sib_twice_ffi(x: i64) -> i64\nextern fn \
            app_quad_ffi(x: i64) -> i64\n\npub fn quad(x: i64) -> i64 {\n    app_quad_ffi(x)\n}\n",
        );
        assert!(collect(&app, &unbridged).unserved.is_empty());
    }

    /// The host bridge of a `wj run` provides externs no `ffi` defines: those it names are served,
    /// the others still warn.
    #[test]
    fn an_extern_the_host_bridge_provides_is_not_reported() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path());
        write(
            &app.join("src/quad.wj"),
            "extern fn bridged_ffi(x: i64) -> i64\nextern fn \
            nowhere_ffi(x: i64) -> i64\nextern fn app_quad_ffi(x: i64) -> i64\n",
        );
        let all = collect(&app, &|name| name == "bridged_ffi")
            .unserved
            .join("\n");
        assert!(
            all.contains("nowhere_ffi") && !all.contains("bridged_ffi"),
            "{all}"
        );
    }

    /// The C library serves a symbol it has with a signature the interpreter can call; the name
    /// alone is not enough.
    #[cfg(unix)]
    #[test]
    fn a_c_library_extern_is_reported_only_when_its_signature_cannot_be_called() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path());
        write(
            &app.join("src/quad.wj"),
            "extern fn abs(x: i32) -> i32\nextern fn getpid() -> i32\n\
            extern fn strlen(s: string) -> i64\nextern fn app_quad_ffi(x: i64) -> i64\n",
        );
        let halves = collect(&app, &unbridged);
        let all = halves.unserved.join("\n");
        assert!(
            all.contains("`strlen`") && !all.contains("`abs`") && !all.contains("`getpid`"),
            "{all}"
        );
    }

    /// One cause, one warning: an extern whose body is beside a sibling's generated `ffi/mod.rs` is
    /// not W0021 as well, and an extern no file defines still is.
    #[test]
    fn a_siblings_generated_ffi_mod_rs_is_the_one_warning_for_what_its_files_define() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path());
        write(&tmp.path().join("sib/ffi/mod.rs"), &built_mod_rs("helper"));
        write(
            &app.join("src/quad.wj"),
            "extern fn sib_twice_ffi(x: i64) -> i64\nextern fn \
            nowhere_ffi(x: i64) -> i64\nextern fn app_quad_ffi(x: i64) -> i64\n",
        );
        let halves = collect(&app, &unbridged);
        assert!(halves.problems.is_empty(), "{:?}", halves.problems);
        assert_eq!(halves.crates.len(), 1, "the app's own Rust half is served");
        assert_eq!(halves.unserved.len(), 2, "{:?}", halves.unserved);
        let (built, undefined) = (&halves.unserved[0], &halves.unserved[1]);
        assert!(
            built.contains("[ffi.extern_fn]") && built.contains("1 `extern fn`(s) of `sib`"),
            "{built}"
        );
        assert!(
            undefined.contains("W0021") && undefined.contains("nowhere_ffi"),
            "{undefined}"
        );
    }

    /// A Cargo entry for a Windjammer package (any spelling of its path) is never copied into the
    /// generated crate's manifest: the host links the sibling itself, from its generated
    /// manifest.
    #[test]
    fn a_cargo_entry_for_a_windjammer_package_is_not_copied_into_the_crate_manifest() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path());
        for path in ["../sib", "../sib/build", "../sib/gen"] {
            write(
                &app.join("Cargo.toml"),
                &format!(
                    "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                    [lib]\npath = \"lib.rs\"\n\n[dependencies]\nsib = {{ path = \"{path}\" }}\n"
                ),
            );
            let halves = collect(&app, &unbridged);
            let manifest = &halves
                .crates
                .iter()
                .find(|c| c.dir_name == "wj_pkg_app")
                .unwrap()
                .cargo_toml;
            assert!(!manifest.contains("sib"), "{path}: {manifest}");
        }
    }

    /// A hand-written Rust crate that sits inside a Windjammer package's directory (no generator
    /// marker in its manifest) is an ordinary Rust dependency: it stays in the generated crate's
    /// manifest, at its absolute path.
    #[test]
    fn a_hand_written_crate_inside_a_package_stays_in_the_crate_manifest() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path());
        write(
            &tmp.path().join("sib/ffi-sys/Cargo.toml"),
            "[package]\nname = \"ffi-sys\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write(&tmp.path().join("sib/ffi-sys/src/lib.rs"), "");
        write(
            &app.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
            [lib]\npath = \"lib.rs\"\n\n[dependencies]\nffi-sys = { path = \"../sib/ffi-sys\" }\n",
        );
        let halves = collect(&app, &unbridged);
        let manifest = &halves
            .crates
            .iter()
            .find(|c| c.dir_name == "wj_pkg_app")
            .unwrap()
            .cargo_toml;
        assert!(manifest.contains("ffi-sys = "), "{manifest}");
    }

    /// A `mod.rs` as the compiled build writes it for a directory whose only module is `module`
    /// (the real writer).
    fn built_mod_rs(module: &str) -> String {
        let out = tempfile::tempdir().unwrap();
        write(
            &out.path().join(format!("{module}.rs")),
            "pub fn made() {}\n",
        );
        crate::build_utils::generate_mod_file(out.path()).unwrap();
        std::fs::read_to_string(out.path().join("mod.rs")).unwrap()
    }

    /// A hybrid package named `pkg` whose Cargo `lib.rs` is `lib`.
    fn package(lib: &str) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("wj.toml"),
            "[package]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
        );
        write(
            &tmp.path().join("Cargo.toml"),
            "[package]\nname = \"pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write(&tmp.path().join("src/lib.rs"), lib);
        tmp
    }

    const VERSIONING_WJ: &str = "extern fn pkg_api_version() -> i64\n\npub fn version() -> i64 {\n    pkg_api_version()\n}\n";
    const VERSIONING_RS: &str =
        "#[no_mangle]\npub extern \"C\" fn pkg_api_version() -> i64 {\n    7\n}\n";

    /// A package whose `ffi/mod.rs` is checked-in build output for a module that exists only as
    /// `.wj`.
    fn package_with_built_ffi() -> tempfile::TempDir {
        let tmp = package("mod ffi;\n");
        write(&tmp.path().join("src/ffi/versioning.wj"), VERSIONING_WJ);
        write(
            &tmp.path().join("src/ffi/mod.rs"),
            &built_mod_rs("versioning"),
        );
        tmp
    }

    /// The warnings a run prints while it prepares the host. Only for a package that needs no host,
    /// so cargo never runs.
    fn warnings_without_a_host(root: &Path) -> Vec<String> {
        assert!(
            collect(root, &unbridged).crates.is_empty(),
            "the package needs a host build"
        );
        let mut lines = Vec::new();
        let host = crate::cli::crate_host_build::ensure(
            root,
            &[],
            &unbridged,
            Output::default(),
            &mut |l| lines.push(l.to_string()),
        )
        .unwrap();
        assert!(host.is_none());
        lines
    }

    #[test]
    fn a_generated_ffi_mod_rs_is_not_mounted_and_is_warned_about_once() {
        let tmp = package_with_built_ffi();
        let halves = collect(tmp.path(), &unbridged);
        assert!(halves.crates.is_empty(), "{}", halves.crates[0].lib_rs);
        assert!(halves.sigs.is_empty());
        assert_eq!(halves.unserved.len(), 1, "{:?}", halves.unserved);
        let file = tmp.path().join("src").join("ffi").join("mod.rs");
        assert!(
            halves.unserved[0].contains(&file.display().to_string()),
            "{}",
            halves.unserved[0]
        );
        // the id the load warning and the failing call carry
        assert!(
            halves.unserved[0].contains("1 `extern fn`(s)")
                && halves.unserved[0].contains("[ffi.extern_fn]"),
            "{}",
            halves.unserved[0]
        );

        assert_eq!(
            warnings_without_a_host(tmp.path()),
            [format!("warning: {}", halves.unserved[0])]
        );
    }

    #[test]
    fn a_hand_written_ffi_mod_rs_is_mounted() {
        let tmp = package("mod ffi;\n");
        write(&tmp.path().join("src/versioning.wj"), VERSIONING_WJ);
        write(
            &tmp.path().join("src/ffi/mod.rs"),
            "// Module declarations\npub mod versioning;\n",
        );
        write(&tmp.path().join("src/ffi/versioning.rs"), VERSIONING_RS);
        let halves = collect(tmp.path(), &unbridged);
        assert!(halves.unserved.is_empty(), "{:?}", halves.unserved);
        assert_eq!(halves.crates.len(), 1);
        assert!(
            halves.crates[0].lib_rs.contains("pub mod ffi;"),
            "{}",
            halves.crates[0].lib_rs
        );
        assert_eq!(
            halves.crates[0].inputs.len(),
            2,
            "{:?}",
            halves.crates[0].inputs
        );
        assert_eq!(
            halves
                .sigs
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["extern::pkg_api_version"]
        );
    }

    /// `src/trace/mod.rs` declares a module of the package; the `.wj` sources call it as
    /// `crate::trace::..`.
    fn package_with_trace(mod_rs: &str) -> tempfile::TempDir {
        let tmp = package("mod trace;\n");
        write(
            &tmp.path().join("src/report.wj"),
            "use crate::trace::frame_count\n\npub fn frames() -> i64 {\n    frame_count()\n}\n",
        );
        write(&tmp.path().join("src/trace/mod.rs"), mod_rs);
        tmp
    }

    #[test]
    fn a_generated_module_mod_rs_is_not_mounted_and_is_warned_about_once() {
        // `trace/` holds only `frames.wj` and the checked-in build output, no `mod.wj`
        let tmp = package_with_trace(&built_mod_rs("frames"));
        write(
            &tmp.path().join("src/trace/frames.wj"),
            "pub fn frame_count() -> i64 {\n    1\n}\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        assert!(halves.crates.is_empty(), "{}", halves.crates[0].lib_rs);
        assert_eq!(halves.unserved.len(), 1, "{:?}", halves.unserved);
        let file = tmp.path().join("src").join("trace").join("mod.rs");
        assert!(
            halves.unserved[0].contains(&file.display().to_string())
                && halves.unserved[0].contains("`crate::trace`"),
            "{}",
            halves.unserved[0]
        );
        assert_eq!(
            warnings_without_a_host(tmp.path()),
            [format!("warning: {}", halves.unserved[0])]
        );

        // hand-written Rust elsewhere in the package is still served, without the generated module
        write(&tmp.path().join("src/lib.rs"), "mod trace;\nmod clock;\n");
        write(
            &tmp.path().join("src/clock.rs"),
            "pub fn ticks() -> i64 {\n    2\n}\n",
        );
        write(
            &tmp.path().join("src/timer.wj"),
            "use crate::clock::ticks\n\npub fn now() -> i64 {\n    ticks()\n}\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        assert_eq!(halves.crates.len(), 1);
        let lib_rs = &halves.crates[0].lib_rs;
        assert!(
            lib_rs.contains("pub mod clock;") && !lib_rs.contains("pub mod trace;"),
            "{lib_rs}"
        );
        assert_eq!(halves.unserved.len(), 1, "{:?}", halves.unserved);
    }

    #[test]
    fn a_hand_written_module_mod_rs_is_mounted() {
        let tmp = package_with_trace("// Module declarations\nmod counter;\npub fn frame_count() -> i64 {\n    counter::COUNT\n}\n");
        write(
            &tmp.path().join("src/trace/counter.rs"),
            "pub const COUNT: i64 = 3;\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        assert!(halves.unserved.is_empty(), "{:?}", halves.unserved);
        assert_eq!(halves.crates.len(), 1);
        assert!(
            halves.crates[0].lib_rs.contains("pub mod trace;"),
            "{}",
            halves.crates[0].lib_rs
        );
        assert_eq!(
            halves.crates[0].inputs.len(),
            2,
            "{:?}",
            halves.crates[0].inputs
        );
        assert_eq!(
            halves
                .sigs
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["trace::frame_count"]
        );
    }

    const VF_WJ: &str = "use crate::vf::make\n\npub fn three() -> i64 {\n    make(3)\n}\n";

    /// The `lib.rs` of the one host crate `collect` writes for the package at `root`.
    fn host_lib_rs(root: &Path) -> String {
        let halves = collect(root, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        halves.crates[0].lib_rs.clone()
    }

    #[test]
    fn a_rust_module_used_by_a_mounted_one_is_mounted_too() {
        let tmp = package("pub mod simple_vnode;\npub mod vf;\n");
        write(
            &tmp.path().join("src/simple_vnode.rs"),
            "pub struct V(pub u32);\n",
        );
        write(
            &tmp.path().join("src/vf.rs"),
            "use crate::simple_vnode::V;\npub fn make(n: u32) -> u32 {\n    V(n).0\n}\n",
        );
        write(&tmp.path().join("src/vf_test.wj"), VF_WJ);
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            lib_rs.contains("pub mod vf;") && lib_rs.contains("pub mod simple_vnode;"),
            "{lib_rs}"
        );
    }

    #[test]
    fn the_closure_follows_groups_globs_renames_and_chains() {
        let tmp = package("mod a;\nmod b;\nmod c;\nmod d;\nmod e;\nmod f;\n");
        write(
            &tmp.path().join("src/vf.wj"),
            "use crate::a::make\n\npub fn three() -> i64 {\n    make(3)\n}\n",
        );
        write(
            &tmp.path().join("src/a.rs"),
            "use crate::{b::X, c as cc};\npub fn make(n: i64) -> i64 {\n    n + X\n}\n",
        );
        write(
            &tmp.path().join("src/b.rs"),
            "pub use crate::d::*;\npub const X: i64 = 1;\n",
        );
        write(
            &tmp.path().join("src/c.rs"),
            "pub fn c() -> i64 {\n    crate::e::e()\n}\n",
        );
        write(&tmp.path().join("src/d.rs"), "pub fn d() {}\n");
        write(
            &tmp.path().join("src/e.rs"),
            "pub fn e() -> i64 {\n    1\n}\n",
        );
        write(&tmp.path().join("src/f.rs"), "pub fn f() {}\n");
        let lib_rs = host_lib_rs(tmp.path());
        for m in ["a", "b", "c", "d", "e"] {
            assert!(lib_rs.contains(&format!("pub mod {m};")), "{m}: {lib_rs}");
        }
        assert!(!lib_rs.contains("pub mod f;"), "{lib_rs}");
    }

    #[test]
    fn a_mention_in_a_comment_or_string_mounts_nothing() {
        let tmp = package("mod simple_vnode;\nmod clock;\nmod vf;\n");
        write(
            &tmp.path().join("src/simple_vnode.rs"),
            "pub struct V(pub u32);\n",
        );
        write(
            &tmp.path().join("src/clock.rs"),
            "pub fn ticks() -> i64 {\n    2\n}\n",
        );
        // `.wj`: `crate::simple_vnode` only in a comment, `crate::clock` only in a string
        write(
            &tmp.path().join("src/vf_test.wj"),
            &format!(
                "// crate::simple_vnode is not \
            imported\n{VF_WJ}\npub fn s() -> string {{\n    \"use crate::clock::ticks\"\n}}\n"
            ),
        );
        // `.rs`: the same two mentions, in a comment and a string
        write(
            &tmp.path().join("src/vf.rs"),
            "// use crate::simple_vnode::V;\npub fn make(n: u32) \
            -> u32 {\n    let _ = \"crate::clock::ticks\";\n    n\n}\n",
        );
        let lib_rs = host_lib_rs(tmp.path());
        assert!(lib_rs.contains("pub mod vf;"), "{lib_rs}");
        assert!(
            !lib_rs.contains("simple_vnode") && !lib_rs.contains("clock"),
            "{lib_rs}"
        );
    }

    #[test]
    fn a_crate_path_in_a_body_is_a_parsed_use_of_the_module() {
        let tmp = package("mod clock;\nmod vf;\n");
        write(
            &tmp.path().join("src/clock.rs"),
            "pub fn ticks() -> i64 {\n    2\n}\n",
        );
        write(
            &tmp.path().join("src/vf.rs"),
            "pub fn make(n: u32) -> u32 {\n    n\n}\n",
        );
        write(
            &tmp.path().join("src/a_test.wj"),
            "pub fn three() -> i64 {\n    crate::clock::ticks()\n}\n",
        );
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            lib_rs.contains("pub mod clock;") && !lib_rs.contains("pub mod vf;"),
            "{lib_rs}"
        );
    }

    const CLOCK_RS: &str = "pub fn ticks() -> i64 {\n    2\n}\n";

    /// A package whose `vf.wj` calls `crate::vf::make`, with the Cargo `lib.rs` `lib` and `vf.rs` =
    /// `body` + `make`.
    fn vf_package(lib: &str, body: &str) -> tempfile::TempDir {
        let tmp = package(lib);
        write(&tmp.path().join("src/vf_test.wj"), VF_WJ);
        write(
            &tmp.path().join("src/vf.rs"),
            &format!("{body}\npub fn make(n: u32) -> u32 {{\n    n\n}}\n"),
        );
        tmp
    }

    /// The attribute lines directly above `pub mod {m};` in a generated `lib.rs`.
    fn mount_attrs(lib_rs: &str, m: &str) -> Vec<String> {
        let lines: Vec<&str> = lib_rs.lines().collect();
        let i = lines
            .iter()
            .position(|l| *l == format!("pub mod {m};"))
            .unwrap_or_else(|| panic!("{m} is not mounted: {lib_rs}"));
        lines[..i]
            .iter()
            .rev()
            .take_while(|l| l.starts_with("#["))
            .map(|l| l.to_string())
            .collect()
    }

    fn mounted(lib_rs: &str, m: &str) -> bool {
        lib_rs.lines().any(|l| l == format!("pub mod {m};"))
    }

    #[test]
    fn a_use_in_a_wj_body_mounts_the_module() {
        let tmp = package("mod clock;\nmod vf;\n");
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        write(
            &tmp.path().join("src/vf.rs"),
            "pub fn make(n: u32) -> u32 {\n    n\n}\n",
        );
        write(
            &tmp.path().join("src/a_test.wj"),
            "pub fn three() -> i64 {\n    use crate::clock::ticks\n    ticks()\n}\n",
        );
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            mounted(&lib_rs, "clock") && !mounted(&lib_rs, "vf"),
            "{lib_rs}"
        );
    }

    #[test]
    fn a_mod_rs_brings_its_declared_children_and_not_stray_files() {
        let tmp = package("mod trace;\n");
        write(
            &tmp.path().join("src/report.wj"),
            "use crate::trace::frame_count\n\npub fn frames() -> i64 {\n    frame_count()\n}\n",
        );
        write(
            &tmp.path().join("src/trace/mod.rs"),
            "mod counter;\npub fn frame_count() -> i64 {\n    counter::COUNT\n}\n",
        );
        write(
            &tmp.path().join("src/trace/counter.rs"),
            "pub const COUNT: i64 = 3;\n",
        );
        write(
            &tmp.path().join("src/trace/stray.rs"),
            "pub const STRAY: i64 = 4;\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        let names: Vec<String> = halves.crates[0]
            .inputs
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            ["mod.rs", "counter.rs"],
            "{:?}",
            halves.crates[0].inputs
        );
        assert!(!halves.key_text().contains("STRAY"));
    }

    #[test]
    fn the_closure_skips_ffi_wj_backed_and_build_output_modules_with_a_note_each() {
        let tmp = vf_package(
            "mod ffi;\nmod wjmod;\nmod built;\nmod vf;\n",
            "use crate::ffi::f;\nuse crate::wjmod::g;\nuse crate::built::h;\n",
        );
        write(&tmp.path().join("src/ffi/mod.rs"), "pub fn f() {}\n");
        write(&tmp.path().join("src/wjmod.rs"), "pub fn g() {}\n");
        write(&tmp.path().join("src/wjmod.wj"), "pub fn g() {\n}\n");
        write(&tmp.path().join("src/built/mod.rs"), &built_mod_rs("h"));
        let halves = collect(tmp.path(), &unbridged);
        let lib_rs = &halves.crates[0].lib_rs;
        for m in ["ffi", "wjmod", "built"] {
            assert!(!mounted(lib_rs, m), "{m}: {lib_rs}");
            let note = halves
                .unserved
                .iter()
                .find(|n| n.contains(&format!("`crate::{m}`")));
            let note = note.unwrap_or_else(|| panic!("no note for {m}: {:?}", halves.unserved));
            assert!(note.contains("vf.rs"), "{note}");
        }
        assert_eq!(halves.unserved.len(), 3, "{:?}", halves.unserved);
    }

    #[test]
    fn a_cycle_of_uses_mounts_each_module_once() {
        let tmp = package("mod a;\nmod b;\nmod vf;\n");
        write(&tmp.path().join("src/vf_test.wj"), VF_WJ);
        write(
            &tmp.path().join("src/vf.rs"),
            "use crate::a::A;\npub fn make(n: u32) -> u32 {\n    n\n}\n",
        );
        write(
            &tmp.path().join("src/a.rs"),
            "use crate::b::B;\npub struct A;\n",
        );
        write(
            &tmp.path().join("src/b.rs"),
            "use crate::a::A;\npub struct B;\n",
        );
        let lib_rs = host_lib_rs(tmp.path());
        for m in ["vf", "a", "b"] {
            assert_eq!(
                lib_rs.matches(&format!("pub mod {m};")).count(),
                1,
                "{m}: {lib_rs}"
            );
        }
    }

    #[test]
    fn closure_files_are_inputs_of_the_host_key() {
        let tmp = vf_package("mod clock;\nmod vf;\n", "use crate::clock::ticks;\n");
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        let before = collect(tmp.path(), &unbridged);
        assert!(
            before.crates[0]
                .inputs
                .iter()
                .any(|f| f.ends_with("clock.rs")),
            "{:?}",
            before.crates[0].inputs
        );
        // the key reads the files when asked, so take it before the rewrite
        let before_key = before.key_text();
        write(
            &tmp.path().join("src/clock.rs"),
            "pub fn ticks() -> i64 {\n    3\n}\n",
        );
        let after = collect(tmp.path(), &unbridged);
        assert_ne!(before_key, after.key_text());
    }

    #[test]
    fn a_cfg_on_the_mod_item_is_carried_onto_the_mount() {
        let tmp = vf_package(
            "mod vf;\n#[cfg(feature = \"web\")]\nmod web;\n#[cfg(target_os = \"linux\")]\nmod \
                plat;\n",
            "use crate::web::w;\nuse crate::plat::p;\n",
        );
        write(&tmp.path().join("src/web.rs"), "pub fn w() {}\n");
        write(&tmp.path().join("src/plat.rs"), "pub fn p() {}\n");
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            mount_attrs(&lib_rs, "web").contains(&"#[cfg(feature = \"web\")]".to_string()),
            "{lib_rs}"
        );
        assert!(
            mount_attrs(&lib_rs, "plat").contains(&"#[cfg(target_os = \"linux\")]".to_string()),
            "{lib_rs}"
        );
        // a module without a gate gets only its `#[path]`
        let vf = mount_attrs(&lib_rs, "vf");
        assert_eq!(vf.len(), 1, "{lib_rs}");
        assert!(vf[0].starts_with("#[path = "), "{lib_rs}");
    }

    /// The package's Cargo.toml with `extra` (`[features]`, `[dependencies]`) after the package
    /// table.
    fn with_cargo(tmp: &tempfile::TempDir, extra: &str) {
        write(
            &tmp.path().join("Cargo.toml"),
            &format!(
                "[package]\nname = \"pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{extra}"
            ),
        );
    }

    /// `vf` as the seed module (the `.wj` imports it), declared with `decl`.
    fn seed_vf(decl: &str, cargo_extra: &str) -> tempfile::TempDir {
        let tmp = package(&format!("{decl}\n"));
        with_cargo(&tmp, cargo_extra);
        write(&tmp.path().join("src/vf_test.wj"), VF_WJ);
        write(
            &tmp.path().join("src/vf.rs"),
            "pub fn make(n: u32) -> u32 {\n    n\n}\n",
        );
        tmp
    }

    #[test]
    fn a_seed_module_whose_cfg_is_off_has_no_signatures_and_a_note() {
        // `web` is not a default feature: the module is compiled out, so a signature for it could
        // not build
        let tmp = seed_vf(
            "#[cfg(feature = \"web\")]\nmod vf;",
            "[features]\ndefault = []\nweb = []\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        let sigs: Vec<&str> = halves.sigs.iter().map(|s| s.name.as_str()).collect();
        assert!(sigs.is_empty() && halves.crates.is_empty(), "{sigs:?}");
        assert!(
            halves
                .unserved
                .iter()
                .any(|n| n.contains("`crate::vf`") && n.contains("#[cfg(feature = \"web\")]")),
            "{:?}",
            halves.unserved
        );
    }

    #[test]
    fn a_seed_module_whose_cfg_is_on_is_gated_and_the_host_gets_the_features() {
        let tmp = seed_vf(
            "#[cfg(feature = \"web\")]\nmod vf;",
            "[features]\ndefault = [\"web\"]\nweb = []\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        assert!(halves.unserved.is_empty(), "{:?}", halves.unserved);
        let krate = &halves.crates[0];
        assert!(
            mount_attrs(&krate.lib_rs, "vf").contains(&"#[cfg(feature = \"web\")]".to_string()),
            "{}",
            krate.lib_rs
        );
        assert!(
            krate.cargo_toml.contains("[features]"),
            "{}",
            krate.cargo_toml
        );
        assert!(
            krate.cargo_toml.contains("default = [\"web\"]")
                && krate.cargo_toml.contains("web = []"),
            "{}",
            krate.cargo_toml
        );
        assert_eq!(
            halves
                .sigs
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["vf::make"]
        );
    }

    #[test]
    fn a_seed_cfg_is_decided_by_the_default_features_and_the_target_of_the_binary() {
        let cases = [
            ("feature = \"web\"", true),
            ("feature = \"gone\"", false),
            ("target_os = \"no_such_os\"", false),
            ("not(target_os = \"no_such_os\")", true),
            ("any(unix, windows)", true),
            ("all(unix, windows)", false),
            ("not(test)", true),
            ("test", false),
            ("doc", false),
            ("miri", false),
            ("not(doc)", true),
            ("target_env = \"no_such_env\"", false),
            ("target_vendor = \"no_such_vendor\"", false),
            ("target_family = \"no_such_family\"", false),
            (
                "all(feature = \"web\", not(target_os = \"no_such_os\"))",
                true,
            ),
        ];
        for (cfg, on) in cases {
            let tmp = seed_vf(
                &format!("#[cfg({cfg})]\nmod vf;"),
                "[features]\ndefault = [\"web\"]\nweb = []\n",
            );
            let halves = collect(tmp.path(), &unbridged);
            assert_eq!(
                !halves.sigs.is_empty(),
                on,
                "cfg({cfg}): {:?}",
                halves.unserved
            );
        }
    }

    #[test]
    fn the_host_features_leave_out_what_names_a_windjammer_dependency() {
        let tmp = seed_vf(
            "mod vf;",
            "[dependencies]\nsibling = { path = \"sibling\", optional = true }\n\n[features]\n\
                default = [\"web\"]\nweb = [\"dep:sibling\", \"extra\"]\nextra = []\nfast = \
                [\"sibling/fast\", \"extra\"]\nonly = [\"sibling\"]\n",
        );
        write(
            &tmp.path().join("sibling/wj.toml"),
            "[package]\nname = \"sibling\"\nversion = \"0.1.0\"\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        let toml = &halves.crates[0].cargo_toml;
        assert!(!toml.contains("sibling"), "{toml}");
        for line in [
            "default = [\"web\"]",
            "web = [\"extra\"]",
            "extra = []",
            "fast = [\"extra\"]",
            "only = []",
        ] {
            assert!(toml.lines().any(|l| l == line), "{line}: {toml}");
        }
    }

    #[test]
    fn a_seed_cfg_the_host_cannot_decide_has_no_signatures_and_a_note() {
        // a flag nothing models, and one that depends on the profile of the build: neither is
        // assumed true
        for cfg in [
            "some_unmodeled_flag",
            "debug_assertions",
            "all(not(target_os = \"no_such_os\"), some_unmodeled_flag)",
            "any(target_os = \"no_such_os\", some_unmodeled_flag)",
        ] {
            let tmp = seed_vf(&format!("#[cfg({cfg})]\nmod vf;"), "");
            let halves = collect(tmp.path(), &unbridged);
            assert!(
                halves.sigs.is_empty() && halves.crates.is_empty(),
                "cfg({cfg})"
            );
            assert!(
                halves
                    .unserved
                    .iter()
                    .any(|n| n.contains("`crate::vf`") && n.contains("cannot be decided")),
                "cfg({cfg}): {:?}",
                halves.unserved
            );
        }
        // the same flag in a part that is off anyway is still decided
        let tmp = seed_vf("#[cfg(all(test, some_unmodeled_flag))]\nmod vf;", "");
        assert!(collect(tmp.path(), &unbridged)
            .unserved
            .iter()
            .all(|n| !n.contains("cannot be decided")));
    }

    #[test]
    fn the_cfg_of_items_inside_a_seed_module_follows_the_default_features() {
        let tmp = seed_vf(
            "mod vf;",
            "[features]\ndefault = [\"web\"]\nweb = []\nother = []\n",
        );
        write(
            &tmp.path().join("src/vf.rs"),
            "pub fn make(n: u32) -> u32 {\n    n\n}\n#[cfg(feature = \"web\")]\npub fn on(n: u32) \
                -> u32 {\n    n\n}\n#[cfg(feature = \"other\")]\npub fn off(n: u32) -> u32 {\n    \
                n\n}\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        let mut names: Vec<&str> = halves.sigs.iter().map(|s| s.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["vf::make", "vf::on"]);
    }

    #[test]
    fn a_feature_naming_a_target_only_dependency_keeps_the_dependency_and_a_dangling_one_is_dropped(
    ) {
        let tmp = seed_vf(
            "mod vf;",
            "[target.'cfg(windows)'.dependencies]\nwin_only = { path = \"win_only\", optional = \
                true }\n\n[features]\ndefault = []\nwin = [\"dep:win_only\"]\nwin2 = \
                [\"win_only/f\", \"win_only?/g\"]\nbad = [\"dep:ghost\", \"ghost2/f\", \
                \"ghost3?/f\", \"ghost4\", \"win\"]\n",
        );
        write(
            &tmp.path().join("win_only/Cargo.toml"),
            "[package]\nname = \"win_only\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        let toml = &halves.crates[0].cargo_toml;
        assert!(
            toml.contains("[target.\"cfg(windows)\".dependencies]"),
            "{toml}"
        );
        assert!(
            toml.lines()
                .any(|l| l.starts_with("win_only = { ") && l.contains("optional = true")),
            "{toml}"
        );
        for line in [
            "win = [\"dep:win_only\"]",
            "win2 = [\"win_only/f\", \"win_only?/g\"]",
            "bad = [\"win\"]",
        ] {
            assert!(toml.lines().any(|l| l == line), "{line}: {toml}");
        }
        assert!(!toml.contains("ghost"), "{toml}");
    }

    #[test]
    fn a_target_key_with_a_combining_accent_is_written_as_a_valid_toml_key() {
        // `{:?}` would write the combining accent as `\u{301}`, which TOML does not accept
        let key = "cfg(target_os = \"e\u{301}\")";
        let tmp = seed_vf(
            "mod vf;",
            &format!(
                "[target.'{key}'.dependencies]\nwin_only = {{ path = \"win_only\", optional = \
                true }}\n"
            ),
        );
        write(
            &tmp.path().join("win_only/Cargo.toml"),
            "[package]\nname = \"win_only\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        let toml = &halves.crates[0].cargo_toml;
        let doc: toml::Value = toml::from_str(toml).unwrap_or_else(|e| panic!("{e}: {toml}"));
        let deps = doc["target"][key]["dependencies"].as_table().unwrap();
        assert!(deps.contains_key("win_only"), "{toml}");
    }

    #[test]
    fn the_runtime_line_is_valid_toml_for_a_path_with_a_combining_accent() {
        let line = runtime_line(Path::new("/rt/e\u{301}/runtime"), &["web", "fs\\x"]);
        let doc: toml::Value = toml::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        let dep = &doc["windjammer-runtime"];
        assert_eq!(dep["path"].as_str(), Some("/rt/e\u{301}/runtime"), "{line}");
        assert_eq!(dep["features"][1].as_str(), Some("fs\\x"), "{line}");
    }

    #[test]
    fn the_feature_allowlist_drops_implicit_features_of_dep_forms_and_dep_forms_of_plain_deps() {
        let cargo: toml::Value = toml::from_str(
            "[features]\nuses_dep = [\"dep:opt\"]\nimplicit = [\"opt\"]\nimplicit2 = [\"opt2\"]\n\
                plain = [\"dep:plain_dep\"]\nunwritten = [\"dep:gone\"]\n",
        )
        .unwrap();
        let written = BTreeMap::from([
            ("opt".to_string(), true),
            ("opt2".to_string(), true),
            ("plain_dep".to_string(), false),
        ]);
        let table = feature_table(&cargo, &written);
        // `dep:opt` exists, so `opt` is no longer an implicit feature and the bare entry is
        // dropped; `opt2` has no `dep:` form, so its implicit feature stays
        assert_eq!(table["uses_dep"], ["dep:opt"]);
        assert!(table["implicit"].is_empty(), "{table:?}");
        assert_eq!(table["implicit2"], ["opt2"]);
        // `dep:` needs an optional, written dependency
        assert!(table["plain"].is_empty(), "{table:?}");
        assert!(table["unwritten"].is_empty(), "{table:?}");
    }

    #[test]
    fn dep_feature_entries_enable_the_optional_dependency_unless_weak_or_plain() {
        let written = BTreeMap::from([
            ("x".to_string(), true),
            ("y".to_string(), false),
            ("z".to_string(), true),
        ]);
        let closure = |features: &str| {
            let cargo: toml::Value =
                toml::from_str(&format!("[features]\ndefault = [\"t\"]\n{features}")).unwrap();
            enabled_features(&cargo, &written)
        };
        // `x/f` on an optional `x` turns on the implicit feature `x`
        let a = closure("t = [\"x/f\"]\n");
        assert!(a.contains("x"), "{a:?}");
        // `x?/f` does not
        let b = closure("t = [\"x?/f\"]\n");
        assert!(!b.contains("x"), "{b:?}");
        // `dep:x` enables the dependency, not a feature named `x`
        let c = closure("t = [\"dep:x\"]\n");
        assert!(!c.contains("x"), "{c:?}");
        // a plain dependency has no feature to enable
        let d = closure("t = [\"y/f\"]\n");
        assert!(!d.contains("y"), "{d:?}");
        // `dep:z` elsewhere removes the implicit feature `z`, so `z/f` does not turn it on
        let e = closure("t = [\"z/f\"]\nu = [\"dep:z\"]\n");
        assert!(!e.contains("z"), "{e:?}");
    }

    #[test]
    fn same_name_declarations_are_all_mounted_each_with_its_gate_and_its_uses_followed() {
        // `vf.rs` reaches `crate::sys`, declared once per platform; each file uses a module of its
        // own
        let tmp = vf_package(
            "mod vf;\nmod ua;\nmod ub;\n#[cfg(unix)]\nmod sys;\n#[cfg(windows)]\n#[path = \
                \"sys_win.rs\"]\nmod sys;\n",
            "use crate::sys::id;\n",
        );
        write(
            &tmp.path().join("src/sys.rs"),
            "use crate::ua::A;\npub fn id() -> i64 {\n    1\n}\n",
        );
        write(
            &tmp.path().join("src/sys_win.rs"),
            "use crate::ub::B;\npub fn id() -> i64 {\n    2\n}\n",
        );
        write(&tmp.path().join("src/ua.rs"), "pub struct A;\n");
        write(&tmp.path().join("src/ub.rs"), "pub struct B;\n");
        let halves = collect(tmp.path(), &unbridged);
        let krate = &halves.crates[0];
        let lib_rs = &krate.lib_rs;
        assert_eq!(
            lib_rs.lines().filter(|l| *l == "pub mod sys;").count(),
            2,
            "{lib_rs}"
        );
        assert!(
            lib_rs.contains("#[cfg(unix)]\n#[path = ")
                && lib_rs.contains("#[cfg(windows)]\n#[path = "),
            "{lib_rs}"
        );
        assert!(
            lib_rs.contains("sys.rs\"") && lib_rs.contains("sys_win.rs\""),
            "{lib_rs}"
        );
        assert!(mounted(lib_rs, "ua") && mounted(lib_rs, "ub"), "{lib_rs}");
        for f in ["sys.rs", "sys_win.rs", "ua.rs", "ub.rs"] {
            assert_eq!(
                krate.inputs.iter().filter(|i| i.ends_with(f)).count(),
                1,
                "{f}: {:?}",
                krate.inputs
            );
        }
    }

    #[test]
    fn same_name_seed_declarations_give_one_set_of_signatures() {
        // the second declaration is the one whose gate is on; the first is compiled out
        let tmp = package(
            "mod vf;\n#[cfg(target_os = \"no_such_os\")]\nmod sys;\n\
            #[cfg(not(target_os = \"no_such_os\"))]\n#[path = \"sys_b.rs\"]\nmod sys;\n",
        );
        write(
            &tmp.path().join("src/sys_test.wj"),
            "use crate::sys::id\n\npub fn one() -> i64 {\n    id()\n}\n",
        );
        write(
            &tmp.path().join("src/vf.rs"),
            "pub fn make(n: u32) -> u32 {\n    n\n}\n",
        );
        write(
            &tmp.path().join("src/sys.rs"),
            "pub fn id() -> i64 {\n    1\n}\n",
        );
        write(
            &tmp.path().join("src/sys_b.rs"),
            "pub fn id() -> i64 {\n    2\n}\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        assert!(halves.unserved.is_empty(), "{:?}", halves.unserved);
        assert_eq!(
            halves
                .sigs
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["sys::id"]
        );
        assert_eq!(
            halves.crates[0]
                .lib_rs
                .lines()
                .filter(|l| *l == "pub mod sys;")
                .count(),
            2,
            "{}",
            halves.crates[0].lib_rs
        );

        // one file declared twice with both gates on (`web` is a default feature): the signatures
        // are written once
        with_cargo(&tmp, "[features]\ndefault = [\"web\"]\nweb = []\n");
        write(
            &tmp.path().join("src/lib.rs"),
            "mod vf;\n#[cfg(feature = \"web\")]\n#[path = \
            \"sys_b.rs\"]\nmod sys;\n#[cfg(not(feature = \"gone\"))]\n#[path = \"sys_b.rs\"]\nmod \
            sys;\n",
        );
        let halves = collect(tmp.path(), &unbridged);
        assert_eq!(
            halves
                .sigs
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["sys::id"]
        );
        assert_eq!(
            halves.crates[0]
                .inputs
                .iter()
                .filter(|i| i.ends_with("sys_b.rs"))
                .count(),
            1,
            "{:?}",
            halves.crates[0].inputs
        );
    }

    #[test]
    fn a_glob_of_the_crate_root_is_a_note_and_a_root_glob_does_not_hide_the_item_note() {
        for glob in ["use crate::*;", "use super::*;", "use super::{*};"] {
            let tmp = vf_package("mod vf;\n", glob);
            let halves = collect(tmp.path(), &unbridged);
            assert!(
                halves
                    .unserved
                    .iter()
                    .any(|n| n.contains("vf.rs") && n.contains("glob")),
                "{glob}: {:?}",
                halves.unserved
            );
        }
        // `super::*` two modules deep is not the crate root
        let tmp = vf_package("mod vf;\nmod foo;\n", "use crate::foo::F;\n");
        write(
            &tmp.path().join("src/foo/mod.rs"),
            "mod bar;\npub struct F;\n",
        );
        write(&tmp.path().join("src/foo/bar.rs"), "use super::*;\n");
        let halves = collect(tmp.path(), &unbridged);
        assert!(
            !halves.unserved.iter().any(|n| n.contains("glob")),
            "{:?}",
            halves.unserved
        );

        // `Config` is an item of `lib.rs`; the glob re-export `pub use error::*` may or may not
        // provide it
        let tmp = vf_package(
            "mod error;\nmod vf;\npub use error::*;\npub struct Config;\n",
            "use crate::Config;\n",
        );
        write(&tmp.path().join("src/error.rs"), "pub struct Error;\n");
        let halves = collect(tmp.path(), &unbridged);
        assert!(
            halves.crates[0].lib_rs.contains("pub use crate::error::*;"),
            "{}",
            halves.crates[0].lib_rs
        );
        assert!(
            halves
                .unserved
                .iter()
                .any(|n| n.contains("`crate::Config`") && n.contains("vf.rs")),
            "{:?}",
            halves.unserved
        );
    }

    #[test]
    fn a_root_reexport_of_a_dependency_is_reexported_and_an_unknown_one_is_a_note() {
        let tmp = vf_package(
            "mod vf;\npub use serde_like::Thing;\npub use serde_like::{Other as Renamed};\n",
            "use crate::Thing;\nuse crate::Renamed;\n",
        );
        with_cargo(&tmp, "[dependencies]\nserde-like = \"1\"\n");
        let halves = collect(tmp.path(), &unbridged);
        let lib_rs = &halves.crates[0].lib_rs;
        assert!(lib_rs.contains("pub use ::serde_like::Thing;"), "{lib_rs}");
        assert!(
            lib_rs.contains("pub use ::serde_like::Other as Renamed;"),
            "{lib_rs}"
        );
        assert!(halves.unserved.is_empty(), "{:?}", halves.unserved);

        let tmp = vf_package("mod vf;\npub use missing::Thing;\n", "use crate::Thing;\n");
        let halves = collect(tmp.path(), &unbridged);
        assert!(
            !halves.crates[0].lib_rs.contains("missing"),
            "{}",
            halves.crates[0].lib_rs
        );
        assert!(
            halves
                .unserved
                .iter()
                .any(|n| n.contains("`Thing`") && n.contains("`missing`")),
            "{:?}",
            halves.unserved
        );
    }

    #[test]
    fn super_in_an_inline_module_is_that_module_and_one_more_super_is_the_root() {
        // in `vf.rs` (a module of the root) `inner` is `crate::vf::inner`: its `super` is `vf`, and
        // `deeper`'s third `super` is the root
        let tmp = vf_package(
            "mod vf;\nmod clock;\nmod shape;\n",
            "mod inner {\n    use super::clock::C;\n    mod deeper {\n        use \
                super::super::super::shape::S;\n    }\n}\n",
        );
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        write(&tmp.path().join("src/shape.rs"), "pub struct S;\n");
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            !mounted(&lib_rs, "clock") && mounted(&lib_rs, "shape"),
            "{lib_rs}"
        );
    }

    #[test]
    fn a_use_under_cfg_test_mounts_nothing() {
        let tmp = vf_package(
            "mod vf;\nmod t1;\nmod t2;\nmod t3;\nmod t4;\nmod t5;\nmod prod;\n",
            "#[cfg(test)]\nuse crate::t1::A;\n\
             #[cfg(test)]\nmod tests {\n    use crate::t2::B;\n}\n\
             #[cfg(all(test, feature = \"x\"))]\nfn only_in_tests() {\n    crate::t3::f();\n}\n\
             struct S;\n#[cfg(test)]\nimpl S {\n    fn y() {\n        crate::t4::f();\n    }\n}\n\
             fn body() {\n    #[cfg(test)]\n    use crate::t5::C;\n}\n\
             #[cfg(not(test))]\nuse crate::prod::P;\n",
        );
        for m in ["t1", "t2", "t3", "t4", "t5", "prod"] {
            write(&tmp.path().join(format!("src/{m}.rs")), "pub fn f() {}\n");
        }
        let lib_rs = host_lib_rs(tmp.path());
        for m in ["t1", "t2", "t3", "t4", "t5"] {
            assert!(!mounted(&lib_rs, m), "{m}: {lib_rs}");
        }
        assert!(mounted(&lib_rs, "prod"), "{lib_rs}");
    }

    #[test]
    fn a_nested_module_is_followed_and_is_a_host_key_input() {
        // `foo/mod.rs` declares `bar` (found next to it) and `baz` (by `#[path]`); both use other
        // modules
        let tmp = vf_package(
            "mod vf;\nmod foo;\nmod clock;\nmod shape;\n",
            "use crate::foo::F;\n",
        );
        write(
            &tmp.path().join("src/foo/mod.rs"),
            "mod bar;\n#[path = \"../other/baz.rs\"]\nmod baz;\npub struct F;\n",
        );
        write(
            &tmp.path().join("src/foo/bar.rs"),
            "use crate::clock::ticks;\n",
        );
        write(
            &tmp.path().join("src/other/baz.rs"),
            "use super::super::shape::S;\n",
        );
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        write(&tmp.path().join("src/shape.rs"), "pub struct S;\n");
        let halves = collect(tmp.path(), &unbridged);
        let lib_rs = &halves.crates[0].lib_rs;
        assert!(
            mounted(lib_rs, "clock") && mounted(lib_rs, "shape"),
            "{lib_rs}"
        );
        let inputs = &halves.crates[0].inputs;
        for f in ["bar.rs", "baz.rs", "clock.rs", "shape.rs"] {
            assert!(inputs.iter().any(|i| i.ends_with(f)), "{f}: {inputs:?}");
        }
    }

    #[test]
    fn a_path_attribute_in_a_rs_file_is_followed() {
        let tmp = vf_package(
            "mod vf;\nmod clock;\n",
            "#[path = \"inner/deep.rs\"]\nmod deep;\n",
        );
        write(
            &tmp.path().join("src/inner/deep.rs"),
            "use crate::clock::ticks;\n",
        );
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        let halves = collect(tmp.path(), &unbridged);
        assert!(
            mounted(&halves.crates[0].lib_rs, "clock"),
            "{}",
            halves.crates[0].lib_rs
        );
        assert!(
            halves.crates[0]
                .inputs
                .iter()
                .any(|i| i.ends_with("deep.rs")),
            "{:?}",
            halves.crates[0].inputs
        );
    }

    #[test]
    fn super_from_a_crate_root_module_is_the_crate_root() {
        let tmp = vf_package(
            "mod vf;\nmod clock;\nmod other;\n",
            "use super::clock::ticks;\nuse super::{other::O};\n",
        );
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        write(&tmp.path().join("src/other.rs"), "pub struct O;\n");
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            mounted(&lib_rs, "clock") && mounted(&lib_rs, "other"),
            "{lib_rs}"
        );
    }

    #[test]
    fn super_inside_a_nested_module_is_not_the_crate_root() {
        // `foo/mod.rs` is depth 1; `foo/bar.rs` is depth 2, so its `super::clock` is `foo::clock`,
        // not `crate::clock`
        let tmp = vf_package("mod vf;\nmod foo;\nmod clock;\n", "use crate::foo::F;\n");
        write(
            &tmp.path().join("src/foo/mod.rs"),
            "mod bar;\npub mod clock {}\npub struct F;\n",
        );
        write(&tmp.path().join("src/foo/bar.rs"), "use super::clock::C;\n");
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        let lib_rs = host_lib_rs(tmp.path());
        assert!(!mounted(&lib_rs, "clock"), "{lib_rs}");
    }

    #[test]
    fn a_crate_path_in_a_macro_is_a_use_of_the_module() {
        let tmp = vf_package(
            "mod vf;\nmod clock;\nmod fmt2;\nmod mac;\n",
            "fn show() {\n    println!(\"{}\", crate::clock::ticks());\n}\nmacro_rules! m {\n    \
                () => { crate::mac::M };\n}\nthread_local! {\n    static T: i64 = \
                    crate::fmt2::f();\n}\n",
        );
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        write(
            &tmp.path().join("src/fmt2.rs"),
            "pub fn f() -> i64 {\n    1\n}\n",
        );
        write(&tmp.path().join("src/mac.rs"), "pub struct M;\n");
        let lib_rs = host_lib_rs(tmp.path());
        for m in ["clock", "fmt2", "mac"] {
            assert!(mounted(&lib_rs, m), "{m}: {lib_rs}");
        }
    }

    #[test]
    fn a_root_reexport_is_followed_and_is_not_a_module() {
        let tmp = vf_package(
            "mod error;\nmod vf;\npub use error::Error;\npub struct Config;\n",
            "use crate::Error;\nuse crate::Config;\n",
        );
        write(&tmp.path().join("src/error.rs"), "pub struct Error;\n");
        let halves = collect(tmp.path(), &unbridged);
        let lib_rs = &halves.crates[0].lib_rs;
        assert!(
            mounted(lib_rs, "error") && lib_rs.contains("pub use crate::error::Error;"),
            "{lib_rs}"
        );
        assert!(
            !mounted(lib_rs, "Error") && !mounted(lib_rs, "Config"),
            "{lib_rs}"
        );
        // `Config` is an item of lib.rs itself: the host cannot mount it, and says so
        assert!(
            halves
                .unserved
                .iter()
                .any(|n| n.contains("`crate::Config`") && n.contains("vf.rs")),
            "{:?}",
            halves.unserved
        );
    }

    #[test]
    fn a_root_reexport_chain_is_followed() {
        let tmp = vf_package(
            "mod error;\nmod kinds;\nmod vf;\npub use error::Error;\n",
            "use crate::Error;\n",
        );
        write(
            &tmp.path().join("src/error.rs"),
            "pub use crate::kinds::Kind as Error;\n",
        );
        write(&tmp.path().join("src/kinds.rs"), "pub struct Kind;\n");
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            mounted(&lib_rs, "error") && mounted(&lib_rs, "kinds"),
            "{lib_rs}"
        );
    }

    #[test]
    fn a_wj_that_does_not_parse_is_a_note_naming_the_file_and_the_rest_still_counts() {
        let tmp = package("mod clock;\nmod vf;\n");
        write(&tmp.path().join("src/clock.rs"), CLOCK_RS);
        write(
            &tmp.path().join("src/vf.rs"),
            "pub fn make(n: u32) -> u32 {\n    n\n}\n",
        );
        write(
            &tmp.path().join("src/a_test.wj"),
            "use crate::clock::ticks\n\npub fn t() -> i64 {\n    ticks()\n}\n",
        );
        // invalid on purpose (a fixture); it mentions `extern`, which a second parse would also hit
        write(&tmp.path().join("fixtures/bad.wj"), "extern fn ((( {{{ \n");
        let halves = collect(tmp.path(), &unbridged);
        assert!(
            mounted(&halves.crates[0].lib_rs, "clock"),
            "{}",
            halves.crates[0].lib_rs
        );
        let bad: Vec<&String> = halves
            .unserved
            .iter()
            .filter(|n| n.contains("bad.wj"))
            .collect();
        assert_eq!(bad.len(), 1, "{:?}", halves.unserved);
    }

    /// One `.wj` file whose only `crate::<module>` mention is `body`; the module `m` is a plain
    /// Rust module.
    fn wj_mounts(body: &str, m: &str) {
        let tmp = package(&format!("mod {m};\nmod vf;\n"));
        write(
            &tmp.path().join(format!("src/{m}.rs")),
            "pub fn f() -> i64 {\n    1\n}\npub struct S {\n    pub a: i64,\n}\n",
        );
        write(
            &tmp.path().join("src/vf.rs"),
            "pub fn make(n: u32) -> u32 {\n    n\n}\n",
        );
        write(&tmp.path().join("src/a_test.wj"), body);
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            mounted(&lib_rs, m) && !mounted(&lib_rs, "vf"),
            "{body}: {lib_rs}"
        );
    }

    #[test]
    fn a_trait_default_body_in_a_wj_is_walked() {
        wj_mounts(
            "trait Tick {\n    fn two(self) -> i64 {\n        crate::clock::f()\n    }\n}\n",
            "clock",
        );
    }

    #[test]
    fn a_const_initializer_in_a_wj_is_walked() {
        wj_mounts("const LIMIT: i64 = crate::clock::f()\n", "clock");
    }

    #[test]
    fn a_static_initializer_in_a_wj_is_walked() {
        wj_mounts("static COUNT: i64 = crate::clock::f()\n", "clock");
    }

    #[test]
    fn a_struct_literal_path_in_a_wj_is_walked() {
        wj_mounts(
            "pub fn make() -> i64 {\n    let s = crate::shape::S { a: 1 }\n    s.a\n}\n",
            "shape",
        );
    }

    #[test]
    fn an_item_macro_in_a_wj_is_walked() {
        wj_mounts(
            "thread_local! {\n    static T: i64 = crate::clock::f()\n}\n",
            "clock",
        );
    }

    /// A Windjammer-only package `name` (no Cargo manifest of its own) that defines `pub struct
    /// Key`.
    fn sibling(root: &Path, name: &str) {
        write(
            &root.join(name).join("wj.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        );
        write(
            &root.join(name).join("src/lib.wj"),
            "pub struct Key {\n    pub id: u32,\n}\n",
        );
        // the crate the build of the package generated
        generated_crate(root, name, &name.replace('-', "_"));
    }

    /// A hybrid package `app` whose wj.toml declares `deps` (path dependencies) and whose
    /// `ffi/store.rs` is `store_rs`.
    fn app_with(root: &Path, deps: &[&str], store_rs: &str) -> PathBuf {
        let app = root.join("app");
        let declared: String = deps
            .iter()
            .map(|d| format!("{d} = {{ path = \"../{d}\" }}\n"))
            .collect();
        write(
            &app.join("wj.toml"),
            &format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{declared}"
            ),
        );
        write(
            &app.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write(&app.join("src/lib.rs"), "mod ffi;\n");
        write(&app.join("src/ffi/mod.rs"), "pub mod store;\n");
        write(&app.join("src/ffi/store.rs"), store_rs);
        write(
            &app.join("src/store.wj"),
            "extern fn next_id(id: u32) -> u32\n\npub fn bump(id: \
            u32) -> u32 {\n    next_id(id)\n}\n",
        );
        app
    }

    const NEXT_ID_VIA: &str = "#[no_mangle]\npub extern \"C\" fn next_id(id: u32) -> u32 {\n    \
        let k = KEY { id };\n    k.id + 1\n}\n";

    /// The `[dependencies]` of the one host crate `collect` writes for `app`.
    fn host_cargo_toml(app: &Path) -> String {
        let halves = collect(app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        // as the host build writes it: the siblings' `gen/` crates exist, and are linked as the
        // packages they declare
        let host = tempfile::tempdir().unwrap();
        halves.write(host.path()).unwrap();
        std::fs::read_to_string(
            host.path()
                .join("pkgs")
                .join(&halves.crates[0].dir_name)
                .join("Cargo.toml"),
        )
        .unwrap()
    }

    #[test]
    fn a_declared_sibling_the_rust_half_names_is_a_host_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        let app = app_with(
            tmp.path(),
            &["types"],
            &format!("use types::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        let cargo = host_cargo_toml(&app);
        let dep = cargo
            .lines()
            .find(|l| l.starts_with("types = "))
            .unwrap_or_else(|| panic!("{cargo}"));
        assert!(
            dep.contains(&gen_path_for_toml(tmp.path(), "types")),
            "{dep}"
        );
    }

    #[test]
    fn a_sibling_that_is_not_declared_or_only_mentioned_is_not_a_host_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        sibling(tmp.path(), "other");
        sibling(tmp.path(), "unused");
        // `other` sits next to `app` but wj.toml does not declare it; `unused` is declared but only
        // named in a comment and a string; `types` is the one the code uses
        let rs = format!(
            "// use other::Key;\n// use unused::Key;\nuse types::Key;\n{}\npub const \
            NOTE: &str = \"unused::Key other::Key\";\n",
            NEXT_ID_VIA.replace("KEY", "Key")
        );
        let app = app_with(tmp.path(), &["types", "unused"], &rs);
        let cargo = host_cargo_toml(&app);
        assert!(cargo.lines().any(|l| l.starts_with("types = ")), "{cargo}");
        assert!(
            !cargo.contains("other") && !cargo.contains("unused"),
            "{cargo}"
        );
    }

    #[test]
    fn two_siblings_defining_one_name_are_told_apart_by_the_path_the_code_writes() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        sibling(tmp.path(), "shapes");
        let app = app_with(
            tmp.path(),
            &["types", "shapes"],
            &format!("use shapes::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        let cargo = host_cargo_toml(&app);
        assert!(cargo.lines().any(|l| l.starts_with("shapes = ")), "{cargo}");
        assert!(!cargo.lines().any(|l| l.starts_with("types = ")), "{cargo}");
    }

    /// What the compiled build writes for a sibling's `gen/Cargo.toml`: the crate is named with `-`
    /// mapped to `_`.
    fn generated_crate(root: &Path, dir: &str, crate_name: &str) {
        write(
            &root.join(dir).join("gen/Cargo.toml"),
            &format!(
                "[package]\nname = \"{crate_name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"
            ),
        );
    }

    /// The quoted `path` value a host Cargo.toml must hold for the `gen/` of `root/dir`: the form
    /// the compiled build writes (forward slashes, no `\\?\` prefix), whatever the platform.
    fn gen_path_for_toml(root: &Path, dir: &str) -> String {
        let gen = std::fs::canonicalize(root.join(dir)).unwrap().join("gen");
        format!(
            "path = \"{}\"",
            crate::cargo_toml::dependency_management::sanitize_path_for_toml(&gen)
        )
    }

    #[test]
    fn a_sibling_directory_with_a_character_debug_escapes_is_linked_by_a_valid_toml_path() {
        // U+0301 (a combining accent) is written `\u{301}` by `{:?}`, which TOML does not accept
        let tmp = tempfile::tempdir().unwrap();
        let dir = "ty\u{301}pes";
        sibling(tmp.path(), dir);
        let sib = Sibling {
            key: "types".into(),
            dir: std::fs::canonicalize(tmp.path().join(dir)).unwrap(),
        };
        let line = sibling_line(&sib).unwrap();
        let parsed: toml::Value = line
            .parse()
            .unwrap_or_else(|e| panic!("not valid TOML ({e}): {line}"));
        let path = parsed["types"]["path"].as_str().unwrap();
        assert!(path.ends_with("ty\u{301}pes/gen"), "{line}");
        // the renamed package round-trips: the value read back is the name the generated crate
        // declares
        assert_eq!(
            parsed["types"]["package"].as_str(),
            Some("ty\u{301}pes"),
            "{line}"
        );
    }

    #[test]
    fn the_sanitizer_strips_a_verbatim_prefix_and_maps_separators() {
        // `Path::display` is the identity on every OS, so this literal is meaningful everywhere
        assert_eq!(
            crate::cargo_toml::dependency_management::sanitize_path_for_toml(Path::new(
                r"\\?\C:\a\b"
            )),
            "C:/a/b"
        );
    }

    #[test]
    fn a_sibling_directory_with_a_character_debug_escapes_links_by_a_valid_toml_path_alone() {
        // the generated crate is named as the key, so only the `path` value carries the combining
        // accent
        let tmp = tempfile::tempdir().unwrap();
        let dir = "ty\u{301}pes";
        sibling(tmp.path(), dir);
        generated_crate(tmp.path(), dir, "types");
        let sib = Sibling {
            key: "types".into(),
            dir: std::fs::canonicalize(tmp.path().join(dir)).unwrap(),
        };
        let line = sibling_line(&sib).unwrap();
        let parsed: toml::Value = line
            .parse()
            .unwrap_or_else(|e| panic!("not valid TOML ({e}): {line}"));
        assert!(parsed["types"].get("package").is_none(), "{line}");
        assert!(
            parsed["types"]["path"]
                .as_str()
                .unwrap()
                .ends_with("ty\u{301}pes/gen"),
            "{line}"
        );
    }

    #[test]
    fn a_manifest_naming_the_hyphenated_sibling_gets_the_host_link_from_the_generated_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "key-types");
        let app = app_with(
            tmp.path(),
            &["key-types"],
            &format!("use key_types::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        write(
            &app.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n\
                key-types = { path = \"../key-types/gen\" }\n",
        );
        // the package's own line names the hyphenated key; the host writes the underscore crate
        // name from the generated manifest
        let halves = collect(&app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        assert_eq!(
            halves.crates[0].siblings.len(),
            1,
            "{:?}",
            halves.crates[0].siblings
        );
        let cargo = host_cargo_toml(&app);
        let deps: Vec<&str> = cargo
            .lines()
            .filter(|l| l.starts_with("key_types = ") || l.starts_with("key-types"))
            .collect();
        assert_eq!(
            deps.len(),
            1,
            "one link, from the generated manifest: {cargo}"
        );
        assert!(
            deps[0].contains(&gen_path_for_toml(tmp.path(), "key-types")),
            "{cargo}"
        );
        assert!(
            !cargo.contains("../key-types/gen"),
            "the Cargo.toml line is not copied: {cargo}"
        );
    }

    #[test]
    fn a_manifest_naming_sibling_in_a_target_table_gets_the_host_link_from_the_generated_manifest()
    {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        let app = app_with(
            tmp.path(),
            &["types"],
            &format!("use types::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        write(
            &app.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                [target.'cfg(any(unix, windows))'.dependencies]\ntypes = { path = \"../types/gen\" \
                }\n",
        );
        // a target table is read the same way
        let halves = collect(&app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        assert_eq!(
            halves.crates[0].siblings.len(),
            1,
            "{:?}",
            halves.crates[0].siblings
        );
        let cargo = host_cargo_toml(&app);
        let deps: Vec<&str> = cargo
            .lines()
            .filter(|l| l.starts_with("types = ") || l.starts_with("types"))
            .collect();
        assert_eq!(
            deps.len(),
            1,
            "one link, from the generated manifest: {cargo}"
        );
        assert!(
            deps[0].contains(&gen_path_for_toml(tmp.path(), "types")),
            "{cargo}"
        );
        assert!(
            !cargo.contains("../types/gen"),
            "the Cargo.toml line is not copied: {cargo}"
        );
    }

    #[test]
    fn a_graph_that_does_not_resolve_is_the_error_not_a_false_wj0221_nor_a_root_only_run() {
        // `app` declares a path dependency whose wj.toml is not valid TOML: it classifies as a
        // Windjammer package and fails to parse, offline and every time, so the package
        // graph is an error
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("bad/wj.toml"), "[package\nname = = \n");
        let app = app_with(
            tmp.path(),
            &["bad"],
            "#[no_mangle]\npub extern \"C\" fn next_id(id: u32) -> u32 {\n    id + 1\n}\n",
        );
        let halves = collect(&app, &unbridged);
        assert!(halves.crates.is_empty(), "nothing is served half-way");
        let all = halves.problems.join("\n");
        assert!(
            all.contains("does not resolve") && !all.contains("WJ0221"),
            "{all}"
        );
        // the same error `wj check` and `wj build` give
        let check = crate::package::cargo_edges::check(&app).expect_err("check stops too");
        assert_eq!(all, check);
    }

    /// `root` -> `mid` (a hybrid git dependency whose Rust half names `leaf::Key`) -> `leaf` (a git
    /// dependency of `mid`). The bare repositories are seeded in `root/.wj-cache/git` under
    /// `https://example.invalid/*.git`, so resolving needs no network and a
    /// resolution that used another cache root would have to fetch.
    #[test]
    fn the_siblings_of_a_git_dependency_come_from_the_project_graph_and_nothing_is_written_into_it()
    {
        use crate::package::graph::{cache_key, git_cache_dir};
        let git = |dir: &Path, args: &[&str]| -> String {
            let o = std::process::Command::new("git")
                .current_dir(dir)
                .args([
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "user.name=t",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=",
                ])
                .args(args)
                .output()
                .unwrap_or_else(|e| panic!("git must be installed to run this test: {e}"));
            assert!(
                o.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let (leaf_url, mid_url) = (
            "https://example.invalid/leaf.git",
            "https://example.invalid/mid.git",
        );
        let commit = |name: &str, files: &[(&str, String)]| -> String {
            let d = tmp.path().join(format!("src-{name}"));
            for (p, b) in files {
                write(&d.join(p), b);
            }
            git(&d, &["init", "-q"]);
            git(&d, &["add", "."]);
            git(&d, &["commit", "-q", "-m", "x"]);
            git(&d, &["rev-parse", "HEAD"])
        };
        let leaf_rev = commit(
            "leaf",
            &[
                (
                    "wj.toml",
                    "[package]\nname = \"leaf\"\nversion = \"0.1.0\"\n".into(),
                ),
                (
                    "src/lib.wj",
                    "pub struct Key {\n    pub id: u32,\n}\n".into(),
                ),
            ],
        );
        let mid_rev = commit(
            "mid",
            &[
                (
                    "wj.toml",
                    format!(
                        "[package]\nname = \"mid\"\nversion = \"0.1.0\"\n\n\
                    [dependencies]\nleaf = {{ git = \"{leaf_url}\", rev = \"{leaf_rev}\" }}\n"
                    ),
                ),
                (
                    "Cargo.toml",
                    "[package]\nname = \"mid\"\nversion = \"0.1.0\"\nedition = \
                    \"2021\"\n"
                        .into(),
                ),
                ("src/lib.rs", "mod ffi;\n".into()),
                ("src/ffi/mod.rs", "pub mod store;\n".into()),
                (
                    "src/ffi/store.rs",
                    format!(
                        "use leaf::Key;\n\
                    {}",
                        NEXT_ID_VIA.replace("KEY", "Key")
                    ),
                ),
                (
                    "src/store.wj",
                    "extern fn next_id(id: u32) -> u32\n\npub fn bump(id: u32) -> u32 \
                    {\n    next_id(id)\n}\n"
                        .into(),
                ),
            ],
        );
        let cache = git_cache_dir(&root);
        std::fs::create_dir_all(&cache).unwrap();
        for (name, url) in [("leaf", leaf_url), ("mid", mid_url)] {
            let bare = cache.join(format!("{}.git", cache_key(url).unwrap()));
            let bare_s = bare.to_string_lossy().to_string();
            git(
                tmp.path(),
                &[
                    "clone",
                    "-q",
                    "--bare",
                    "--template=",
                    &tmp.path().join(format!("src-{name}")).to_string_lossy(),
                    &bare_s,
                ],
            );
            git(
                tmp.path(),
                &["--git-dir", &bare_s, "config", "remote.origin.url", url],
            );
        }
        write(
            &root.join("wj.toml"),
            &format!(
                "[package]\nname = \"root\"\nversion = \"0.1.0\"\n\n[dependencies]\nmid = {{ \
                git = \"{mid_url}\", rev = \"{mid_rev}\" }}\n"
            ),
        );
        write(&root.join("src/main.wj"), "fn main() {}\n");
        // the siblings' gen crates are not built here: the names are read at write time, not at
        // collect time
        let halves = collect(&root, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        let keys: Vec<&str> = halves.crates[0]
            .siblings
            .iter()
            .map(|s| s.key.as_str())
            .collect();
        assert_eq!(keys, vec!["leaf"], "{:?}", halves.unserved);
        let mid = halves
            .steps
            .iter()
            .find(|st| st.node.name == "mid")
            .unwrap_or_else(|| panic!("no step for mid"));
        assert!(!mid.dir.join(".wj-cache").exists(), "{}", mid.dir.display());
        assert!(!mid.dir.join("wj.lock").exists(), "{}", mid.dir.display());
    }

    #[test]
    fn a_sibling_named_only_in_the_tokens_of_a_macro_is_linked() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        let app = app_with(
            tmp.path(),
            &["types"],
            "macro_rules! wrap {\n    ($e:expr) => {\n        $e\n    };\n}\n\n#[no_mangle]\npub \
                extern \"C\" fn next_id(id: u32) -> u32 {\n    let k = wrap!(types::Key { id \
                });\n    k.id + 1\n}\n",
        );
        let halves = collect(&app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        let keys: Vec<&str> = halves.crates[0]
            .siblings
            .iter()
            .map(|s| s.key.as_str())
            .collect();
        assert_eq!(keys, vec!["types"], "{:?}", halves.unserved);
    }

    #[test]
    fn a_local_module_named_like_a_dependency_links_no_sibling() {
        // `ffi/store.rs` declares its own `mod types` and uses `types::Key`: that is the module,
        // not the sibling `types`
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        let app = app_with(
            tmp.path(),
            &["types"],
            "pub mod types {\n    pub struct Key {\n        pub id: u32,\n    }\n}\n\n\
                #[no_mangle]\npub extern \"C\" fn next_id(id: u32) -> u32 {\n    let k = \
                types::Key { id };\n    k.id + 1\n}\n",
        );
        let halves = collect(&app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        assert!(
            halves.crates[0].siblings.is_empty(),
            "{:?}",
            halves.crates[0].siblings
        );
    }

    #[test]
    fn an_absolute_path_names_the_sibling_even_beside_a_local_module_of_the_same_name() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        let app = app_with(
            tmp.path(),
            &["types"],
            "pub mod types {\n    pub struct Key {\n        pub id: u32,\n    }\n}\n\n\
                #[no_mangle]\npub extern \"C\" fn next_id(id: u32) -> u32 {\n    let k = \
                ::types::Key { id };\n    k.id + 1\n}\n",
        );
        let halves = collect(&app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        let keys: Vec<&str> = halves.crates[0]
            .siblings
            .iter()
            .map(|s| s.key.as_str())
            .collect();
        assert_eq!(keys, vec!["types"], "{:?}", halves.unserved);
    }

    #[test]
    fn a_use_with_a_leading_colon_names_the_sibling_beside_a_local_module() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        let app = app_with(
            tmp.path(),
            &["types"],
            "pub mod types {\n    pub struct Key {\n        pub id: u32,\n    }\n}\n\nuse \
                ::types::Key as Other;\n\n#[no_mangle]\npub extern \"C\" fn next_id(id: u32) -> \
                u32 {\n    let k = Other { id };\n    k.id + 1\n}\n",
        );
        let halves = collect(&app, &unbridged);
        let keys: Vec<&str> = halves.crates[0]
            .siblings
            .iter()
            .map(|s| s.key.as_str())
            .collect();
        assert_eq!(keys, vec!["types"], "{:?}", halves.unserved);
    }

    #[test]
    fn a_sibling_named_only_in_test_code_is_not_linked() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        let app = app_with(
            tmp.path(),
            &["types"],
            "#[no_mangle]\npub extern \"C\" fn next_id(id: u32) -> u32 {\n    id + 1\n}\n\n\
                #[cfg(test)]\nmod tests {\n    use types::Key;\n\n    #[test]\n    fn key() \
                    {\n        let _ = Key { id: 1 };\n    }\n}\n",
        );
        let halves = collect(&app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        assert!(
            halves.crates[0].siblings.is_empty(),
            "{:?}",
            halves.crates[0].siblings
        );
    }

    #[test]
    fn the_path_roots_of_a_file_follow_macro_tokens_and_skip_test_items() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("x.rs");
        write(
            &f,
            "fn f() {\n    m!(a::B, vec![c::D::new()]);\n}\n\n#[cfg(test)]\nfn t() {\n    e::F;\n\
                }\n\n#[cfg(test)]\nmod tests {\n    use g::H;\n}\n",
        );
        let roots: Vec<String> = crate::package::own_rust::rust_path_roots(&f)
            .into_iter()
            .collect();
        assert_eq!(roots, vec!["a".to_string(), "c".to_string()]);
    }

    #[test]
    fn a_mid_package_of_the_project_graph_links_its_own_sibling_without_writing_into_it() {
        // `root` -> `mid` (hybrid, its Rust half names `leaf::Key`) -> `leaf`: the siblings of
        // `mid` come from the project's package graph
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "leaf");
        let mid = app_with(
            tmp.path(),
            &["leaf"],
            &format!("use leaf::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        std::fs::rename(&mid, tmp.path().join("mid")).unwrap();
        write(
            &tmp.path().join("root/wj.toml"),
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n\n[dependencies]\nmid = { path = \
                \"../mid\" }\n",
        );
        write(&tmp.path().join("root/src/main.wj"), "fn main() {}\n");
        let halves = collect(&tmp.path().join("root"), &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        let keys: Vec<&str> = halves.crates[0]
            .siblings
            .iter()
            .map(|s| s.key.as_str())
            .collect();
        assert_eq!(keys, vec!["leaf"], "{:?}", halves.unserved);
    }

    #[test]
    fn a_manifest_naming_sibling_under_a_build_path_gets_the_host_link_from_the_generated_manifest()
    {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        let app = app_with(
            tmp.path(),
            &["types"],
            &format!("use types::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        write(
            &tmp.path().join("types/build/Cargo.toml"),
            "[package]\nname = \"types\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write(
            &app.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n\
                types= { path = \"../types/build\" }\n",
        );
        // `../types/build` is the same package as `../types/gen`
        let halves = collect(&app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        assert_eq!(
            halves.crates[0].siblings.len(),
            1,
            "{:?}",
            halves.crates[0].siblings
        );
        let cargo = host_cargo_toml(&app);
        let deps: Vec<&str> = cargo
            .lines()
            .filter(|l| l.starts_with("types = ") || l.starts_with("types"))
            .collect();
        assert_eq!(
            deps.len(),
            1,
            "one link, from the generated manifest: {cargo}"
        );
        assert!(
            deps[0].contains(&gen_path_for_toml(tmp.path(), "types")),
            "{cargo}"
        );
        assert!(
            !cargo.contains("../types/build"),
            "the Cargo.toml line is not copied: {cargo}"
        );
    }

    #[test]
    fn a_hyphenated_sibling_is_linked_under_the_name_its_generated_crate_declares() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "key-types");
        generated_crate(tmp.path(), "key-types", "key_types");
        let app = app_with(
            tmp.path(),
            &["key-types"],
            &format!("use key_types::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        let cargo = host_cargo_toml(&app);
        let dep = cargo
            .lines()
            .find(|l| l.starts_with("key_types = "))
            .unwrap_or_else(|| panic!("{cargo}"));
        // the key is the crate the Rust names; the package is what the generated Cargo.toml calls
        // itself
        assert!(!dep.contains("package = \"key-types\""), "{dep}");
        assert!(
            dep.contains(&gen_path_for_toml(tmp.path(), "key-types")),
            "{dep}"
        );
    }

    #[test]
    fn a_sibling_whose_generated_crate_has_another_name_is_linked_as_that_package() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "types");
        // a `[project].name` wins over the package name in the compiled build
        generated_crate(tmp.path(), "types", "renamed_types");
        let app = app_with(
            tmp.path(),
            &["types"],
            &format!("use types::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        let cargo = host_cargo_toml(&app);
        let dep = cargo
            .lines()
            .find(|l| l.starts_with("types = "))
            .unwrap_or_else(|| panic!("{cargo}"));
        assert!(dep.contains("package = \"renamed_types\""), "{dep}");
    }

    /// `app` -> `types` -> `base`: the Rust half of `app` names `types::Key`; `base` is `types`'s
    /// own dependency.
    fn app_over_types_over_base(root: &Path) -> PathBuf {
        sibling(root, "base");
        sibling(root, "types");
        write(
            &root.join("types/wj.toml"),
            "[package]\nname = \"types\"\nversion = \"0.1.0\"\n\n[dependencies]\nbase = { path = \
                \"../base\" }\n",
        );
        app_with(
            root,
            &["types"],
            &format!("use types::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        )
    }

    #[test]
    fn changing_a_transitive_siblings_source_changes_the_host_key() {
        let tmp = tempfile::tempdir().unwrap();
        let app = app_over_types_over_base(tmp.path());
        let before = collect(&app, &unbridged).key_text();
        write(
            &tmp.path().join("base/src/lib.wj"),
            "pub struct Key {\n    pub id: u32,\n    pub extra: u32,\n}\n",
        );
        assert_ne!(before, collect(&app, &unbridged).key_text());
    }

    #[test]
    fn building_the_siblings_of_a_dependency_writes_nothing_into_that_dependency() {
        // `app` -> `mid` (hybrid, its Rust half names `leaf::Key`) -> `leaf`
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "leaf");
        let mid = app_with(
            tmp.path(),
            &["leaf"],
            &format!("use leaf::Key;\n{}", NEXT_ID_VIA.replace("KEY", "Key")),
        );
        let mid = std::fs::rename(&mid, tmp.path().join("mid"))
            .map(|_| tmp.path().join("mid"))
            .unwrap();
        write(
            &tmp.path().join("root/wj.toml"),
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n\n[dependencies]\nmid = { path = \
                \"../mid\" }\n",
        );
        write(&tmp.path().join("root/src/main.wj"), "fn main() {}\n");
        let halves = collect(&tmp.path().join("root"), &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        assert!(!mid.join(".wj-cache").exists() && !mid.join("wj.lock").exists());
    }

    #[test]
    fn a_sibling_that_is_not_a_step_of_the_projects_graph_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        sibling(tmp.path(), "stray");
        write(
            &tmp.path().join("app/wj.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        );
        let halves = PkgHalves {
            crates: vec![PkgCrate {
                dir_name: "wj_pkg_app".into(),
                cargo_toml: String::new(),
                lib_rs: String::new(),
                inputs: Vec::new(),
                siblings: vec![Sibling {
                    key: "stray".into(),
                    dir: tmp.path().join("stray"),
                }],
            }],
            ..Default::default()
        };
        let e = halves
            .build_siblings(Output::default(), &mut |_| {})
            .unwrap_err();
        assert!(e.contains("stray"), "{e}");
    }

    #[test]
    fn the_host_key_follows_the_compiler_that_generates_the_siblings() {
        let tmp = tempfile::tempdir().unwrap();
        let app = app_over_types_over_base(tmp.path());
        let halves = collect(&app, &unbridged);
        assert_ne!(
            halves.key_text_with("compiler-a"),
            halves.key_text_with("compiler-b")
        );
        assert_eq!(
            halves.key_text_with("compiler-a"),
            halves.key_text_with("compiler-a")
        );
    }

    #[test]
    fn a_package_without_siblings_has_a_key_that_ignores_the_compiler() {
        let tmp = tempfile::tempdir().unwrap();
        let app = app_with(
            tmp.path(),
            &[],
            "#[no_mangle]\npub extern \"C\" fn next_id(id: u32) -> u32 {\n    id + 1\n}\n",
        );
        let halves = collect(&app, &unbridged);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.unserved);
        assert_eq!(
            halves.key_text_with("compiler-a"),
            halves.key_text_with("compiler-b")
        );
    }
}
