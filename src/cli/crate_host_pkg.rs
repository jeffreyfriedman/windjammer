//! A package's own Rust half, served by the crate host (docs/design/interp-package-rust-half.md, ADR-0031).
//!
//! A hybrid package (a `wj.toml` next to a `Cargo.toml` whose `lib.rs` mounts the generated code) reaches
//! hand-written Rust in two ways: `extern fn`s whose bodies live in `ffi/` (or `src/ffi/`), and `crate::<module>`
//! paths into a Rust module the Cargo `lib.rs` declares. For each such package of the program (the root package and
//! its Windjammer path dependencies) this writes a small library crate, `wj_pkg_<crate>`, that mounts only those
//! hand-written files with `#[path]`, declares the externs as the compiled build does and wraps them in owned Rust
//! functions. The host depends on it and calls the wrappers and module functions like any crate function.

use crate::interpreter::crate_host::sig::{crate_fn_sig_in, CrateFnSig, Opaque, Pass};
use crate::interpreter::host_bridge::ExternSig;
use crate::package::own_rust::{names_module, rust_modules, wj_files};
use crate::parser::{FunctionDecl, Item, Type};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One generated package crate.
pub struct PkgCrate {
    /// Cargo name and directory name under the host's `pkgs/` (`wj_pkg_<crate>`).
    pub dir_name: String,
    pub cargo_toml: String,
    pub lib_rs: String,
    /// Every Rust file the crate mounts (their contents are part of the host key).
    pub inputs: Vec<PathBuf>,
    /// The package directory (canonical) this crate is the Rust half of.
    pub pkg_dir: PathBuf,
    /// Sibling Windjammer packages whose `ffi` module this crate's Rust names (`sib::ffi::..`): the name Rust code uses
    /// (the Cargo dependency key) and the sibling's canonical directory. A sibling is found by directory, never by name.
    pub needs: Vec<(String, PathBuf)>,
}

/// One `extern fn` declaration of a package's `.wj` code.
pub struct DeclaredExtern {
    pub name: String,
    /// The crate name of the package it belongs to.
    pub krate: String,
    /// The file that declares it.
    pub file: PathBuf,
    /// Its signature, when every type can cross a C call; `None` means only a package's `ffi` can serve it.
    pub sig: Option<ExternSig>,
}

/// The Rust halves of a program's packages.
#[derive(Default)]
pub struct PkgHalves {
    pub sigs: Vec<CrateFnSig>,
    pub crates: Vec<PkgCrate>,
    /// Functions that cannot cross to the host, with the reason.
    pub skipped: Vec<String>,
    /// Manifest errors (WJ0221): a package's `Cargo.toml` links a Windjammer package its `wj.toml` does not declare.
    pub problems: Vec<String>,
    /// What the interpreter cannot serve, each a warning with its reason: a Rust half the host cannot build yet (W0020), an
    /// `extern fn` nothing defines (W0021), a generated file where hand-written Rust belongs. The load goes on; a call into
    /// one traps if it runs.
    pub unserved: Vec<String>,
    /// Every `extern fn` the packages' `.wj` code declares.
    pub declared: Vec<DeclaredExtern>,
    /// Every C symbol the packages' `ffi` code defines (`extern "C" fn` items).
    pub defined: std::collections::BTreeSet<String>,
    /// Some package has an `ffi` module (the program has a Rust half to check the declarations against).
    pub ffi_seen: bool,
    /// The `ffi` modules that are build output and so are not mounted: what they define is not in `defined`.
    built_ffi: Vec<BuiltFfi>,
}

/// An `ffi/mod.rs` the compiled build wrote.
struct BuiltFfi {
    krate: String,
    mod_rs: PathBuf,
    /// The C symbols the Rust files beside it define.
    defs: BTreeSet<String>,
}

impl PkgHalves {
    /// Host key input: the generated crates and the contents of every file they mount.
    pub fn key_text(&self) -> String {
        let mut s = String::new();
        for c in &self.crates {
            s.push_str(&c.dir_name);
            s.push_str(&c.cargo_toml);
            s.push_str(&c.lib_rs);
            for f in &c.inputs {
                s.push_str(&f.display().to_string());
                s.push_str(&std::fs::read_to_string(f).unwrap_or_default());
            }
        }
        s
    }

    /// Write the crates under `host_dir/pkgs/`; returns their `[dependencies]` lines for the host.
    pub fn write(&self, host_dir: &Path) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        for c in &self.crates {
            let dir = host_dir.join("pkgs").join(&c.dir_name);
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            std::fs::write(dir.join("Cargo.toml"), &c.cargo_toml).map_err(|e| e.to_string())?;
            std::fs::write(dir.join("lib.rs"), &c.lib_rs).map_err(|e| e.to_string())?;
            lines.push(format!("{} = {{ path = \"pkgs/{}\" }}", c.dir_name, c.dir_name));
        }
        Ok(lines)
    }
}

/// The packages whose Rust half the program can reach: the root package (named by its library name) and every
/// Windjammer path dependency, `(crate name, canonical package directory)`, from the one walk of the dependency graph
/// (`graph::package_graph`, the one `wj build` and the interpreter's loader use).
fn packages(
    project_root: &Path,
    graph: &crate::package::graph::PackageGraph,
) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let root = crate::package::cargo_edges::canon(project_root);
    if let Some(name) = crate::module_system::project::own_lib_name(project_root) {
        out.push((name, root));
    }
    for step in &graph.steps {
        if !out.iter().any(|(_, d)| d == &step.dir) {
            out.push((step.node.crate_name(), step.dir.clone()));
        }
    }
    out
}

/// Is `file` a `mod.rs` the compiled build wrote? The check in front of every mount of a package's Rust: such a file is not
/// hand-written, and it can declare modules that exist only as `.wj` sources.
fn is_build_output(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| crate::module_system::is_generated_mod_rs(&t))
}

/// The warning for a build output that is not mounted. `lost` says what the run cannot call without it.
fn build_output_note(file: &Path, lost: &str, keep: &str) -> String {
    format!("`{}` is output of the compiled build (its header says so), not hand-written Rust, so {lost}; delete it from the sources or keep the hand-written bodies in {keep}", file.display())
}

/// Every `.rs` file under `dir` (what a mounted module directory may pull in).
fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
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
fn externs(programs: &[&'static crate::parser::Program<'static>]) -> Vec<&'static FunctionDecl<'static>> {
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

fn parse_wj(file: &Path) -> Option<&'static crate::parser::Program<'static>> {
    let src = std::fs::read_to_string(file).ok()?;
    let tokens = crate::lexer::Lexer::new(&src).tokenize_with_locations();
    let mut parser = crate::parser::Parser::new_with_source(tokens, file.display().to_string(), src.clone());
    let program = parser.parse().ok()?;
    Some(Box::leak(Box::new(program)))
}

fn is_string(t: &Type) -> bool {
    matches!(t, Type::String) || matches!(t, Type::Custom(n) if n == "string" || n == "String")
}

/// A TOML value written inline (`{ path = "..", features = [..] }`).
fn inline(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => format!("{s:?}"),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => f.to_string(),
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Datetime(d) => d.to_string(),
        toml::Value::Array(a) => format!("[{}]", a.iter().map(inline).collect::<Vec<_>>().join(", ")),
        toml::Value::Table(t) => format!("{{ {} }}", t.iter().map(|(k, v)| format!("{k} = {}", inline(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// The package's Cargo `[dependencies]` for the generated crate: paths absolute, Windjammer packages left out (their
/// Rust is generated), `windjammer-runtime` replaced by this compiler's runtime.
fn dependency_lines(pkg_dir: &Path, cargo: &toml::Value, sources: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(deps) = cargo.get("dependencies").and_then(|d| d.as_table()) {
        for (name, spec) in deps {
            if name == "windjammer-runtime" {
                continue;
            }
            let mut spec = spec.clone();
            if let Some(t) = spec.as_table_mut() {
                if let Some(p) = t.get("path").and_then(|p| p.as_str()).map(|p| pkg_dir.join(p)) {
                    if p.join("wj.toml").is_file() {
                        continue;
                    }
                    let abs = std::fs::canonicalize(&p).unwrap_or(p);
                    t.insert("path".into(), toml::Value::String(abs.display().to_string()));
                }
            }
            lines.push(format!("{name} = {}", inline(&spec)));
        }
    }
    if sources.iter().any(|s| s.contains("windjammer_runtime")) {
        let rt = crate::cargo_toml::dependency_management::find_windjammer_runtime_path_with(None);
        let map = crate::cargo_toml::runtime_features::FeatureMap::load(&rt);
        let feats = crate::cargo_toml::runtime_features::runtime_features(map.as_ref(), sources.iter().map(|s| s.as_str()));
        let feats = feats.iter().map(|f| format!("{f:?}")).collect::<Vec<_>>().join(", ");
        lines.push(format!("windjammer-runtime = {{ path = {:?}, default-features = false, features = [{feats}] }}", rt.display().to_string()));
    }
    lines
}

/// The shim module for `externs`: the declarations as the compiled build writes them (`string` is `FfiString`)
/// and an owned wrapper per extern that converts as the compiled call site does.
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
        let raw_ret = if str_ret { format!("{ffi}::FfiString") } else { ret.clone() };
        raw.push_str(&format!("        pub fn {}({}) -> {raw_ret};\n", d.name, rp.join(", ")));
        let call = format!("raw::{}({})", d.name, args.join(", "));
        let body = if str_ret { format!("{ffi}::ffi_to_string(unsafe {{ {call} }})") } else { format!("unsafe {{ {call} }}") };
        wrap.push_str(&format!("    pub fn {}({}) -> {ret} {{\n        {body}\n    }}\n", d.name, wp.join(", ")));
    }
    format!("pub mod __wj_extern {{\n    mod raw {{\n        #[allow(improper_ctypes, clashing_extern_declarations)]\n        extern \"C\" {{\n{raw}        }}\n    }}\n{wrap}}}\n")
}

fn package_half(krate: &str, dir: &Path, out: &mut PkgHalves) {
    let Ok(cargo_text) = std::fs::read_to_string(dir.join("Cargo.toml")) else { return };
    let Ok(cargo) = cargo_text.parse::<toml::Value>() else { return };
    let lib_rel = cargo.get("lib").and_then(|l| l.get("path")).and_then(|p| p.as_str()).unwrap_or("src/lib.rs").to_string();
    let lib = dir.join(&lib_rel);
    let files = wj_files(dir);
    let sources_wj: Vec<(PathBuf, String)> = files
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok().map(|t| (f.clone(), t)))
        .collect();
    let texts: Vec<String> = sources_wj.iter().map(|(_, t)| t.clone()).collect();
    let src_root = if dir.join("src").is_dir() { dir.join("src") } else { dir.to_path_buf() };
    let dir_name = format!("wj_pkg_{krate}");
    let mut lib_rs = String::from("// generated by wj (crate host: a package's own Rust half). Do not edit.\n#![allow(dead_code, unused_imports, unused_variables, non_snake_case, clippy::all)]\n");
    let mut inputs = Vec::new();
    let mut sigs = Vec::new();
    // Rust modules the `.wj` sources name as `crate::X` (a Windjammer module of that name wins)
    for (module, file) in rust_modules(&lib) {
        let wj_module = src_root.join(format!("{module}.wj")).is_file() || src_root.join(&module).join("mod.wj").is_file();
        if module == "ffi" || wj_module || !names_module(&texts, &module) {
            continue;
        }
        let Some(parent) = file.parent() else { continue };
        if is_build_output(&file) {
            let lost = format!(
                "the interpreter cannot call the functions of `crate::{module}` in `{krate}`"
            );
            out.unserved.push(build_output_note(
                &file,
                &lost,
                &format!("a Rust module `{module}` without a generated header"),
            ));
            continue;
        }
        let source = crate::package::rust_surface_gen::CrateSource {
            name: krate.to_string(),
            package: krate.to_string(),
            version: "0.0.0".into(),
            dir: parent.to_path_buf(),
            lib: file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            features: BTreeSet::new(),
        };
        let generated = match crate::package::rust_surface_gen::generate(&source) {
            Ok(g) => g,
            Err(e) => {
                out.skipped.push(format!("`crate::{module}` of `{krate}`: {e}"));
                continue;
            }
        };
        let text = crate::package::rust_surface_gen::render(&generated, crate::package::rust_surface_gen::Mode::Cache, None);
        let surface = crate::package::rust_surface::parse_surface(krate, file.clone(), text);
        let bytes = crate::interpreter::crate_host::sig::byte_monomorphs(&surface.text);
        let scope = Opaque { krate, types: &[], self_ty: None };
        for f in &surface.fns {
            match crate_fn_sig_in(&scope, f) {
                Ok(mut sig) => {
                    if let Some((_, names)) = bytes.iter().find(|(n, _)| *n == sig.name) {
                        sig.bytes_or_str = sig.params.iter().enumerate().filter(|(_, (p, _, _))| names.contains(p)).map(|(i, _)| i).collect();
                    }
                    sig.call = Some(format!("::{dir_name}::{module}::{}", sig.name));
                    sig.name = format!("{module}::{}", sig.name);
                    sigs.push(sig);
                }
                Err(why) => out.skipped.push(why),
            }
        }
        lib_rs.push_str(&format!("#[path = {:?}]\npub mod {module};\n", file.display().to_string()));
        if file.file_name().is_some_and(|n| n == "mod.rs") {
            rs_files(parent, &mut inputs);
        } else {
            inputs.push(file.clone());
        }
    }
    // `extern fn`s whose bodies the package's `ffi` directory provides (the compiled test build mounts the same one)
    let ffi_dir = [dir.join("ffi"), dir.join("src").join("ffi")].into_iter().find(|d| d.join("mod.rs").is_file());
    // every `extern fn` this package declares: `collect` warns about the ones nothing serves, once every `ffi` is read
    let parsed: Vec<(PathBuf, &'static crate::parser::Program<'static>)> = sources_wj
        .iter()
        .filter(|(_, t)| t.contains("extern"))
        .filter_map(|(f, _)| parse_wj(f).map(|p| (f.clone(), p)))
        .collect();
    for (file, program) in &parsed {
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
        // never mounted, so what its files define is not served; `undefined_externs` says so once every `ffi` is read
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
        let programs: Vec<_> = parsed.iter().map(|(_, p)| *p).collect();
        let mut decls = Vec::new();
        let mut extern_sigs = Vec::new();
        // the hand-written Rust of `ffi/`, parsed once: a symbol is defined by an `extern "C" fn` item, never by text
        let mut ffi_paths = Vec::new();
        rs_files(&ffi_dir, &mut ffi_paths);
        let ffi_files = match parse_all(&ffi_paths) {
            Ok(f) => f,
            Err(why) => {
                // Rust that does not parse would not compile in the compiled build either: stop the load, naming the file
                out.problems.push(format!("extern fns of `{krate}`: {why}"));
                return;
            }
        };
        let defs = extern_defs(&ffi_files);
        out.defined.extend(defs.iter().cloned());
        for d in externs(&programs) {
            // an `extern fn` links by symbol: the package whose `ffi` code defines it serves it, however many
            // packages declare it (an app declares what a sibling's `ffi` defines)
            if !defs.contains(&d.name) {
                continue;
            }
            match crate_fn_sig_in(&Opaque { krate, types: &[], self_ty: None }, d) {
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
    let mut needs = Vec::new();
    {
        // every Rust file the crate mounts, and the generated `lib.rs`, parsed: the sibling a path names is its first segment
        let mut paths = inputs.clone();
        paths.sort();
        paths.dedup();
        let mut files = match parse_all(&paths) {
            Ok(f) => f,
            Err(why) => {
                out.problems.push(format!("package `{krate}`: {why}"));
                return;
            }
        };
        if let Ok(generated) = syn::parse_file(&lib_rs) {
            files.push(generated);
        }
        // Rust names a dependency by its Cargo key; the sibling it is, is the package directory the key's path reaches
        for link in crate::package::cargo_edges::cargo_links(dir, &cargo) {
            let (sib, root) = (&link.key, link.root);
            let used = sibling_uses(&files, sib);
            if used.is_empty() {
                continue;
            }
            if used.iter().all(|seg| seg == "ffi") {
                if !needs.iter().any(|(k, d)| k == sib && d == &root) {
                    needs.push((sib.clone(), root));
                }
            } else {
                // the Rust half names items the sibling's Windjammer code generates; only a compiled build of that
                // sibling provides them, so the host cannot serve this package yet (its calls stay unbridged)
                let other: Vec<&str> = used
                    .iter()
                    .filter(|s| *s != "ffi")
                    .map(|s| s.as_str())
                    .collect();
                out.unserved.push(format!("W0020: package `{krate}`: its Rust half names items `{sib}`'s Windjammer code generates ({}); the crate host serves a sibling's `ffi` module only, so this package's externs stay unbridged", other.join(", ")));
                return;
            }
        }
    }
    let mut sources: Vec<String> = inputs.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
    sources.push(lib_rs.clone());
    let mut cargo_toml = format!("[package]\nname = \"{dir_name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[lib]\npath = \"lib.rs\"\n\n[dependencies]\n");
    for line in dependency_lines(dir, &cargo, &sources) {
        cargo_toml.push_str(&line);
        cargo_toml.push('\n');
    }
    out.sigs.extend(sigs);
    out.crates.push(PkgCrate {
        dir_name,
        cargo_toml,
        lib_rs,
        inputs,
        pkg_dir: dir.to_path_buf(),
        needs,
    });
}

/// The Rust halves of the packages of the program rooted at `project_root`. `bridged`: does the host bridge of this run
/// (ADR-0023, `wj run` only) provide the `extern fn` of this name.
pub fn collect(project_root: &Path, bridged: &dyn Fn(&str) -> bool) -> PkgHalves {
    let mut out = PkgHalves::default();
    // a graph that does not resolve is the error, never an empty graph (every Cargo link would then read as undeclared)
    let graph = match crate::package::graph::package_graph(project_root, false) {
        Ok(g) => g,
        Err(e) => {
            out.problems.push(format!(
                "the package graph of {} does not resolve: {e}",
                project_root.display()
            ));
            return out;
        }
    };
    out.problems
        .extend(crate::package::cargo_edges::problems(project_root, &graph));
    for (krate, dir) in packages(project_root, &graph) {
        package_half(&krate, &dir, &mut out);
    }
    let warnings = undefined_externs(&out, bridged);
    out.unserved.extend(warnings);
    link_siblings(&mut out);
    out
}

/// A warning for each declared `extern fn` that nothing serves: no mounted `ffi` defines it, the host bridge does not provide
/// it and the C library cannot run it (the same sources as `Interpreter::extern_served`, asked before the program loads).
/// When the reason is an `ffi/mod.rs` that is build output, one warning per such file says so; the others are W0021 each.
/// Never an error: the compiled build may link a symbol the interpreter cannot see, and a declaration nothing calls is
/// harmless. Silent for a program without an `ffi` module, where the load preflight reports the calls.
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
            "W0021: extern fn `{0}` is declared in {1} but no package's `ffi` defines it as `extern \"C\" fn {0}`, and the C library cannot serve it; check the spelling (a call to it fails if it runs interpreted)",
            d.name,
            d.file.display()
        )
    }));
    out
}

/// Give each crate the sibling crates its Rust half names (`sib::ffi::..` is the `wj_pkg_sib` crate under
/// that name). A crate whose sibling has no crate of its own cannot compile, and neither can what names it: both
/// are dropped with their functions, and the host builds without them.
fn link_siblings(out: &mut PkgHalves) {
    loop {
        let have: Vec<PathBuf> = out.crates.iter().map(|c| c.pkg_dir.clone()).collect();
        let Some(i) = out
            .crates
            .iter()
            .position(|c| c.needs.iter().any(|(_, d)| !have.contains(d)))
        else {
            break;
        };
        let gone = out.crates.remove(i);
        let krate = gone.dir_name.trim_start_matches("wj_pkg_").to_string();
        out.sigs.retain(|s| s.krate != krate);
        out.unserved.push(format!("W0020: package `{krate}`: its Rust half needs a sibling package whose Rust half the crate host does not serve; its externs stay unbridged"))
    }
    let dirs: Vec<(PathBuf, String)> = out
        .crates
        .iter()
        .map(|c| (c.pkg_dir.clone(), c.dir_name.clone()))
        .collect();
    for c in &mut out.crates {
        for (key, d) in &c.needs {
            let Some((_, dep)) = dirs.iter().find(|(p, _)| p == d) else {
                continue;
            };
            c.cargo_toml.push_str(&format!(
                "{key} = {{ package = \"{dep}\", path = \"../{dep}\" }}\n"
            ));
        }
    }
}

/// Parse Rust files; the first that does not parse names itself (a decision is never taken from text it could not read).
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

/// The path segments that follow the crate `sibling` (or a name it is imported under) in the parsed files, without repeats:
/// the second segment of every `use` path and every path in an expression, a type, a pattern or a macro's arguments
/// (`sib::ffi::x` -> `ffi`; `use sib::{A, B}` -> `{..}`; `pub use sib::*` -> `*`).
fn sibling_uses(files: &[syn::File], sibling: &str) -> Vec<String> {
    use syn::visit::Visit;
    use syn::{Ident, UseTree};
    // the segment `tree` names right after the crate; None when it only imports the crate itself
    fn next_segs(tree: &UseTree, out: &mut Vec<String>) {
        match tree {
            UseTree::Path(p) => out.push(p.ident.to_string()),
            UseTree::Name(n) => out.push(n.ident.to_string()),
            UseTree::Rename(r) => out.push(r.ident.to_string()),
            UseTree::Glob(_) => out.push("*".into()),
            UseTree::Group(g) => g.items.iter().for_each(|t| next_segs(t, out)),
        }
    }
    struct Uses {
        names: Vec<String>,
        out: Vec<String>,
        aliases_only: bool,
    }
    impl Uses {
        fn is_crate(&self, i: &Ident) -> bool {
            self.names.iter().any(|n| i == n)
        }
        fn note(&mut self, seg: String) {
            if !self.out.contains(&seg) {
                self.out.push(seg);
            }
        }
        /// `use` tree whose root is the crate: its first segments are items of the crate (a `self` import adds no item).
        fn root(&mut self, t: &UseTree) {
            match t {
                UseTree::Path(p) if self.is_crate(&p.ident) => {
                    let mut segs = Vec::new();
                    next_segs(&p.tree, &mut segs);
                    for s in segs.into_iter().filter(|s| s != "self") {
                        self.note(s);
                    }
                }
                UseTree::Group(g) => g.items.iter().for_each(|t| self.root(t)),
                _ => {}
            }
        }
        /// An import of the crate itself (`use sib;`, `use sib as s;`, `extern crate sib as s;`): `s` names the crate from here on.
        fn aliases(&mut self, t: &UseTree) {
            match t {
                UseTree::Rename(r) if self.is_crate(&r.ident) => {
                    self.names.push(r.rename.to_string())
                }
                UseTree::Group(g) => g.items.iter().for_each(|t| self.aliases(t)),
                _ => {}
            }
        }
        fn tokens(&mut self, ts: proc_macro2::TokenStream) {
            use proc_macro2::TokenTree as T;
            let toks: Vec<T> = ts.into_iter().collect();
            let mut prev_colons = false;
            let mut i = 0;
            while i < toks.len() {
                match &toks[i] {
                    T::Group(g) => self.tokens(g.stream()),
                    T::Ident(id) if !prev_colons && self.is_crate(id) => {
                        if let (Some(T::Punct(a)), Some(T::Punct(b)), Some(T::Ident(seg))) =
                            (toks.get(i + 1), toks.get(i + 2), toks.get(i + 3))
                        {
                            if a.as_char() == ':' && b.as_char() == ':' {
                                self.note(seg.to_string());
                            }
                        }
                    }
                    _ => {}
                }
                prev_colons = matches!(&toks[i], T::Punct(p) if p.as_char() == ':');
                i += 1;
            }
        }
    }
    impl<'ast> Visit<'ast> for Uses {
        fn visit_item_use(&mut self, u: &'ast syn::ItemUse) {
            if self.aliases_only {
                self.aliases(&u.tree);
            } else {
                self.root(&u.tree);
            }
        }
        fn visit_item_extern_crate(&mut self, c: &'ast syn::ItemExternCrate) {
            if self.aliases_only && self.is_crate(&c.ident) {
                if let Some((_, alias)) = &c.rename {
                    self.names.push(alias.to_string());
                }
            }
        }
        fn visit_path(&mut self, p: &'ast syn::Path) {
            if !self.aliases_only && p.segments.len() >= 2 && self.is_crate(&p.segments[0].ident) {
                self.note(p.segments[1].ident.to_string());
            }
            syn::visit::visit_path(self, p);
        }
        fn visit_macro(&mut self, m: &'ast syn::Macro) {
            if !self.aliases_only {
                self.tokens(m.tokens.clone());
            }
            syn::visit::visit_macro(self, m);
        }
    }
    let mut u = Uses {
        names: vec![sibling.to_string()],
        out: Vec::new(),
        aliases_only: true,
    };
    files.iter().for_each(|f| u.visit_file(f));
    u.aliases_only = false;
    files.iter().for_each(|f| u.visit_file(f));
    u.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_is_named_by_a_whole_path_segment() {
        let t = vec!["use crate::trace_ffi::frame_count\n".to_string()];
        assert!(names_module(&t, "trace_ffi"));
        assert!(!names_module(&t, "trace"));
        assert!(!names_module(&["use mycrate::trace_ffi::x".to_string()], "trace_ffi"));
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
        // a comment, a string, a foreign declaration, a non-C function and a generic spelling the old text search got wrong
        let decoys = parsed("// pub extern \"C\" fn hidden_ffi(x: i64) -> i64 {}\n/* extern \"C\" fn hidden_ffi( */\nconst S: &str = \"extern \\\"C\\\" fn hidden_ffi(\";\nextern \"C\" { pub fn hidden_ffi(x: i64) -> i64; }\nfn hidden_ffi(x: i64) -> i64 { x }\n");
        assert!(!extern_defs(&decoys).contains("hidden_ffi"));
        let spaced = parsed("pub extern \"C\" fn   shown_ffi <T: Copy> (x: T) -> T { x }\nmod inner { #[no_mangle] pub extern \"C\" fn nested_ffi() {} }\n");
        assert!(
            extern_defs(&spaced).contains("shown_ffi")
                && extern_defs(&spaced).contains("nested_ffi")
        );
    }

    #[test]
    fn sibling_uses_tell_ffi_modules_from_generated_items() {
        let t = parsed("use sib::ffi::http::post;\nuse other::{Key, Value};\n// ghost::x\nfn f() { let a = my_sib::q; }\n");
        assert_eq!(sibling_uses(&t, "sib"), vec!["ffi".to_string()]);
        assert_eq!(
            sibling_uses(&t, "other"),
            vec!["Key".to_string(), "Value".to_string()]
        );
        assert!(sibling_uses(&t, "ghost").is_empty());
    }

    /// Must-fail for the old line scan: each of these named the sibling in text but not in code, or in code but not in text.
    #[test]
    fn a_sibling_is_named_by_a_path_not_by_a_line_of_text() {
        let none = parsed("/* use sib::Key; */\nconst S: &str = \"sib::Key\";\n// sib::Key\n");
        assert!(
            sibling_uses(&none, "sib").is_empty(),
            "comments and strings name nothing"
        );
        let aliased = parsed("use sib as s;\nfn f() -> s::Key { s::make() }\n");
        assert_eq!(
            sibling_uses(&aliased, "sib"),
            vec!["Key".to_string(), "make".to_string()]
        );
        let renamed = parsed("extern crate sib as t;\nfn f() { t::ffi::go(); }\n");
        assert_eq!(sibling_uses(&renamed, "sib"), vec!["ffi".to_string()]);
        let glob = parsed("pub use sib::*;\n");
        assert_eq!(sibling_uses(&glob, "sib"), vec!["*".to_string()]);
        let grouped = parsed("use sib::{ffi::go, Key};\n");
        assert_eq!(
            sibling_uses(&grouped, "sib"),
            vec!["ffi".to_string(), "Key".to_string()]
        );
        let in_macro = parsed("fn f() { println!(\"{}\", sib::Key::new()); }\n");
        assert_eq!(sibling_uses(&in_macro, "sib"), vec!["Key".to_string()]);
        let local = parsed("fn f() { crate::sib::Key::new(); other::sib::K; }\n");
        assert!(
            sibling_uses(&local, "sib").is_empty(),
            "a `sib` that is not the crate root is not the crate"
        );
    }

    #[test]
    fn inline_toml_keeps_tables_and_arrays() {
        let v: toml::Value = "x = { path = \"/a\", features = [\"web\"], default-features = false }".parse().unwrap();
        let s = inline(v.get("x").unwrap());
        assert!(s.contains("path = \"/a\"") && s.contains("features = [\"web\"]") && s.contains("default-features = false"), "{s}");
    }

    /// A run without a host bridge (`wj test`, the REPL).
    fn unbridged(_: &str) -> bool {
        false
    }

    fn write(p: &Path, body: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    /// `sib` (defines `sib_twice_ffi`) and `app` (its `ffi` calls `sib::ffi::helper::twice`). `app`'s wj.toml names the
    /// sibling `wj_key`; its Cargo.toml names it `sib`.
    fn app_and_sibling(root: &Path, wj_key: &str) -> PathBuf {
        let sib = root.join("sib");
        write(
            &sib.join("wj.toml"),
            "[package]\nname = \"sib\"\nversion = \"0.1.0\"\n\n[lib]\n",
        );
        write(&sib.join("Cargo.toml"), "[package]\nname = \"sib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"lib.rs\"\n");
        write(&sib.join("lib.rs"), "mod ffi;\n");
        write(&sib.join("ffi/mod.rs"), "pub mod helper;\n");
        write(&sib.join("ffi/helper.rs"), "pub fn twice(x: i64) -> i64 {\n    x * 2\n}\n\n#[no_mangle]\npub extern \"C\" fn sib_twice_ffi(x: i64) -> i64 {\n    twice(x)\n}\n");
        write(&sib.join("src/mod.wj"), "pub mod twice\n");
        write(&sib.join("src/twice.wj"), "extern fn sib_twice_ffi(x: i64) -> i64\n\npub fn twice(x: i64) -> i64 {\n    sib_twice_ffi(x)\n}\n");
        let app = root.join("app");
        write(&app.join("wj.toml"), &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[lib]\n\n[dependencies]\n{wj_key} = {{ path = \"../sib\" }}\n"));
        write(&app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"lib.rs\"\n\n[dependencies]\nsib = { path = \"../sib\" }\n");
        write(&app.join("lib.rs"), "mod ffi;\n");
        write(&app.join("ffi/mod.rs"), "pub mod quad;\n");
        write(&app.join("ffi/quad.rs"), "#[no_mangle]\npub extern \"C\" fn app_quad_ffi(x: i64) -> i64 {\n    sib::ffi::helper::twice(sib::ffi::helper::twice(x))\n}\n");
        write(&app.join("src/mod.wj"), "pub mod quad\n");
        write(&app.join("src/quad.wj"), "extern fn app_quad_ffi(x: i64) -> i64\n\npub fn quad(x: i64) -> i64 {\n    app_quad_ffi(x)\n}\n");
        app
    }

    /// Finding 8: Rust names the sibling by its Cargo key (`sib`), the wj.toml by another (`sib_a`); the link is by directory.
    #[test]
    fn a_sibling_is_linked_by_directory_under_its_cargo_key() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path(), "sib_a");
        let halves = collect(&app, &unbridged);
        assert!(
            halves.problems.is_empty() && halves.unserved.is_empty(),
            "{:?} {:?}",
            halves.problems,
            halves.unserved
        );
        let sib = halves
            .crates
            .iter()
            .find(|c| c.dir_name == "wj_pkg_sib_a")
            .expect("the sibling's crate (named as the app's wj.toml names it)");
        let app_crate = halves
            .crates
            .iter()
            .find(|c| c.dir_name == "wj_pkg_app")
            .expect("the app's crate");
        let line = format!(
            "sib = {{ package = \"{0}\", path = \"../{0}\" }}",
            sib.dir_name
        );
        assert!(
            app_crate.cargo_toml.contains(&line),
            "{}",
            app_crate.cargo_toml
        );
    }

    /// Finding 7: a graph that does not resolve is the error; it never makes every declared edge look undeclared.
    #[test]
    fn a_graph_that_does_not_resolve_is_the_error_not_a_false_wj0221() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path(), "sib");
        write(&tmp.path().join("sib/wj.toml"), "[package\nname = ");
        let halves = collect(&app, &unbridged);
        let all = halves.problems.join("\n");
        assert!(
            all.contains("does not resolve") && !all.contains("WJ0221"),
            "{all}"
        );
    }

    /// Finding 4: Rust in `ffi/` that does not parse stops the load and names the file.
    #[test]
    fn an_ffi_file_that_does_not_parse_stops_the_load_naming_it() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path(), "sib");
        write(&app.join("ffi/x.rs"), "pub fn broken( {\n");
        let halves = collect(&app, &unbridged);
        let all = halves.problems.join("\n");
        assert!(
            all.contains("x.rs") && all.contains("does not parse as Rust"),
            "{all}"
        );
    }

    /// Finding 5: an extern nothing serves is a W0021 warning naming the symbol and the declaring file, never a load error.
    #[test]
    fn an_extern_nothing_defines_warns_w0021_and_the_load_goes_on() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path(), "sib");
        write(&app.join("src/quad.wj"), "extern fn app_quad_fff(x: i64) -> i64\nextern fn app_quad_ffi(x: i64) -> i64\n\npub fn quad(x: i64) -> i64 {\n    app_quad_ffi(x)\n}\n");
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
        write(&app.join("src/quad.wj"), "extern fn sib_twice_ffi(x: i64) -> i64\nextern fn app_quad_ffi(x: i64) -> i64\n\npub fn quad(x: i64) -> i64 {\n    app_quad_ffi(x)\n}\n");
        assert!(collect(&app, &unbridged).unserved.is_empty());
    }

    /// The host bridge of a `wj run` provides externs no `ffi` defines: those it names are served, the others still warn.
    #[test]
    fn an_extern_the_host_bridge_provides_is_not_reported() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path(), "sib");
        write(&app.join("src/quad.wj"), "extern fn bridged_ffi(x: i64) -> i64\nextern fn nowhere_ffi(x: i64) -> i64\nextern fn app_quad_ffi(x: i64) -> i64\n");
        let all = collect(&app, &|name| name == "bridged_ffi")
            .unserved
            .join("\n");
        assert!(
            all.contains("nowhere_ffi") && !all.contains("bridged_ffi"),
            "{all}"
        );
    }

    /// The C library serves a symbol it has with a signature the interpreter can call; the name alone is not enough.
    #[cfg(unix)]
    #[test]
    fn a_c_library_extern_is_reported_only_when_its_signature_cannot_be_called() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path(), "sib");
        write(&app.join("src/quad.wj"), "extern fn abs(x: i32) -> i32\nextern fn getpid() -> i32\nextern fn strlen(s: string) -> i64\nextern fn app_quad_ffi(x: i64) -> i64\n");
        let halves = collect(&app, &unbridged);
        let all = halves.unserved.join("\n");
        assert!(
            all.contains("`strlen`") && !all.contains("`abs`") && !all.contains("`getpid`"),
            "{all}"
        );
    }

    /// A `mod.rs` as the compiled build writes it for a directory whose only module is `module` (the real writer).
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

    /// The package of t-64cd04: `ffi/mod.rs` is checked-in build output for a module that exists only as `.wj`.
    fn package_with_built_ffi() -> tempfile::TempDir {
        let tmp = package("mod ffi;\n");
        write(&tmp.path().join("src/ffi/versioning.wj"), VERSIONING_WJ);
        write(
            &tmp.path().join("src/ffi/mod.rs"),
            &built_mod_rs("versioning"),
        );
        tmp
    }

    /// The warnings a run prints while it prepares the host. Only for a package that needs no host, so cargo never runs.
    fn warnings_without_a_host(root: &Path) -> Vec<String> {
        assert!(
            collect(root, &unbridged).crates.is_empty(),
            "the package needs a host build"
        );
        let mut lines = Vec::new();
        let host = crate::cli::crate_host_build::ensure(root, &[], &unbridged, &mut |l| {
            lines.push(l.to_string())
        })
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

    /// One cause, one warning: an extern whose body is beside a sibling's generated `ffi/mod.rs` is not W0021 as well, and
    /// an extern no file defines still is.
    #[test]
    fn a_siblings_generated_ffi_mod_rs_is_the_one_warning_for_what_its_files_define() {
        let tmp = tempfile::TempDir::new().unwrap();
        let app = app_and_sibling(tmp.path(), "sib");
        write(&tmp.path().join("sib/ffi/mod.rs"), &built_mod_rs("helper"));
        write(
            &app.join("ffi/quad.rs"),
            "#[no_mangle]\npub extern \"C\" fn app_quad_ffi(x: i64) -> i64 {\n    x * 4\n}\n",
        );
        write(&app.join("src/quad.wj"), "extern fn sib_twice_ffi(x: i64) -> i64\nextern fn nowhere_ffi(x: i64) -> i64\nextern fn app_quad_ffi(x: i64) -> i64\n");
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

    /// `src/trace/mod.rs` declares a module of the package; the `.wj` sources call it as `crate::trace::..`.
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
}
